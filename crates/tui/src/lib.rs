//! The IDE (sidebar + panes) and the bare attach view

mod app;
mod clipboard;
mod commands;
mod images;
mod keys;
mod outer;
mod overlay;
mod screen;
mod splash;
mod textbuf;
mod theme;
mod ui;

use std::io::{Write, stdout};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange,
    EnableMouseCapture, EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, queue};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use roboport_core::config::Config;
use roboport_proto::{ClientMsg, CursorShape, Size, ThreadId};
use roboport_runner::conn::Connection;
use tokio::sync::mpsc;

use crate::app::{App, Effect, Mode};
use crate::overlay::Overlay;

pub struct Options {
    pub config: Config,
    pub cwd: PathBuf,
    /// Attach mode: only this thread, no sidebar
    pub attach: Option<ThreadId>,
    pub open_composer: bool,
    /// Project view: the IDE shows only the threads of this project
    pub project: Option<String>,
}

pub enum Outcome {
    Quit,
    Detached,
    ThreadEnded,
}

struct TermGuard {
    kitty: bool,
    mouse: bool,
    title: bool,
}

impl TermGuard {
    fn enter(mouse: bool, title: bool) -> Result<(Self, roboport_proto::OuterColors)> {
        terminal::enable_raw_mode()?;
        let colors = outer::query();
        let kitty = terminal::supports_keyboard_enhancement().unwrap_or(false);
        let mut out = stdout();
        if title {
            push_title(&mut out)?;
        }
        execute!(out, EnterAlternateScreen, EnableBracketedPaste, EnableFocusChange)?;
        if mouse {
            execute!(out, EnableMouseCapture)?;
        }
        if kitty {
            execute!(
                out,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            )?;
        }
        Ok((Self { kitty, mouse, title }, colors))
    }

    fn leave(&self) {
        let mut out = stdout();
        if self.kitty {
            let _ = execute!(out, PopKeyboardEnhancementFlags);
        }
        if self.mouse {
            let _ = execute!(out, DisableMouseCapture);
        }
        let _ = execute!(
            out,
            DisableFocusChange,
            DisableBracketedPaste,
            SetCursorStyle::DefaultUserShape,
            LeaveAlternateScreen
        );
        if self.title {
            let _ = write!(out, "\x1b[23;2t");
            let _ = out.flush();
        }
        let _ = terminal::disable_raw_mode();
    }

    fn resume(&self) -> Result<()> {
        terminal::enable_raw_mode()?;
        let mut out = stdout();
        if self.title {
            push_title(&mut out)?;
        }
        execute!(out, EnterAlternateScreen, EnableBracketedPaste, EnableFocusChange)?;
        if self.mouse {
            execute!(out, EnableMouseCapture)?;
        }
        if self.kitty {
            execute!(
                out,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            )?;
        }
        Ok(())
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        self.leave();
    }
}

/// Save the title of the outer terminal, so leaving can restore it
fn push_title(out: &mut impl Write) -> Result<()> {
    write!(out, "\x1b[22;2t")?;
    out.flush()?;
    Ok(())
}

fn cursor_style(shape: CursorShape) -> SetCursorStyle {
    match shape {
        CursorShape::Block => SetCursorStyle::SteadyBlock,
        CursorShape::Underline => SetCursorStyle::SteadyUnderScore,
        CursorShape::Beam => SetCursorStyle::SteadyBar,
    }
}

fn write_links(out: &mut impl Write, buf: &ratatui::buffer::Buffer, links: &[(u16, u16, u16, String)]) -> Result<()> {
    use ratatui::backend::IntoCrossterm;
    // Save and restore the cursor without a query to the terminal
    write!(out, "\x1b7")?;
    for (x, y, w, url) in links {
        queue!(out, crossterm::cursor::MoveTo(*x, *y))?;
        write!(out, "\x1b]8;;{url}\x1b\\")?;
        for cx in *x..x + w {
            let cell = &buf[(cx, *y)];
            let style: crossterm::style::ContentStyle = cell.style().into_crossterm();
            queue!(out, crossterm::style::PrintStyledContent(style.apply(cell.symbol())))?;
        }
        write!(out, "\x1b]8;;\x1b\\")?;
    }
    queue!(out, crossterm::style::ResetColor, crossterm::style::SetAttribute(crossterm::style::Attribute::Reset))?;
    write!(out, "\x1b8")?;
    Ok(())
}

/// Edit text in $EDITOR. The file lives in the private runtime dir
fn edit_in_editor(text: &str) -> Result<String> {
    let dir = roboport_core::paths::runtime_dir();
    let path = dir.join(format!("prompt-{}.md", std::process::id()));
    {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .context("create prompt file")?;
        f.write_all(text.as_bytes())?;
    }
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
    // EDITOR may carry arguments, like "code --wait"
    let mut parts = editor.split_whitespace();
    let prog = parts.next().unwrap_or("vi");
    let status = std::process::Command::new(prog).args(parts).arg(&path).status();
    let result = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    status.with_context(|| format!("run {editor}"))?;
    Ok(result?.trim_end().to_owned())
}

pub async fn run(conn: Connection, opts: Options) -> Result<Outcome> {
    let Connection { mut reader, mut writer, .. } = conn;
    let (srv_tx, mut srv_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(Some(msg)) = reader.recv().await {
            if srv_tx.send(msg).is_err() {
                break;
            }
        }
    });
    let (cli_tx, mut cli_rx) = mpsc::unbounded_channel::<ClientMsg>();
    tokio::spawn(async move {
        while let Some(msg) = cli_rx.recv().await {
            if writer.send(&msg).await.is_err() {
                break;
            }
        }
    });

    let mode = if opts.attach.is_some() { Mode::Attach } else { Mode::Ide };
    theme::init(&opts.config.ui.theme, &opts.config.ui.colors)?;
    let mut app = App::new(mode, opts.config.clone(), opts.cwd.clone(), cli_tx)?;
    app.scope = opts.project.clone().filter(|_| mode == Mode::Ide);
    if mode == Mode::Ide {
        app.load_ui_state();
    }
    let set_title = mode == Mode::Ide && opts.config.ui.set_title;
    let (guard, colors) = TermGuard::enter(opts.config.ui.mouse, set_title)?;
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(stdout(), LeaveAlternateScreen);
        prev_hook(info);
    }));
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let (w, h) = terminal::size()?;
    app.term_size = Size::new(w, h);
    app.send(ClientMsg::OuterColors(colors));
    match opts.attach {
        Some(id) => app.attach(id),
        None => {
            app.send(ClientMsg::Subscribe);
            // The saved threads can be in any project, so only the full IDE offers them
            if app.scope.is_none() {
                app.send(ClientMsg::ListSaved);
            }
        }
    }
    if opts.open_composer {
        app.open_composer();
    }

    let mut clicked = app.clicked.take().expect("set in App::new");
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut last_shape = None;
    let mut last_title = String::new();
    let mut last_pointer = "";
    let outcome = loop {
        let mut effect = Effect::None;
        tokio::select! {
            ev = events.next() => match ev {
                Some(Ok(ev)) => effect = app.on_event(ev),
                Some(Err(_)) | None => break Outcome::Quit,
            },
            msg = srv_rx.recv() => match msg {
                Some(m) => {
                    app.on_server(m);
                    // Drain what is queued so one frame covers many updates
                    while let Ok(m) = srv_rx.try_recv() {
                        app.on_server(m);
                    }
                }
                None => break Outcome::Quit,
            },
            Some(id) = clicked.recv() => app.on_notify_click(id),
            _ = tick.tick(), if app.needs_tick() => app.tick(),
        }
        match effect {
            Effect::Quit => {
                break if mode == Mode::Attach { Outcome::Detached } else { Outcome::Quit };
            }
            Effect::Editor => {
                drop(events);
                guard.leave();
                let text = match &app.overlay {
                    Some(Overlay::Composer(c)) => c.prompt.text.clone(),
                    _ => String::new(),
                };
                let edited = tokio::task::block_in_place(|| edit_in_editor(&text));
                guard.resume()?;
                // Terminal::clear asks for the cursor position, and the reply can get lost after the editor
                execute!(stdout(), terminal::Clear(terminal::ClearType::All))?;
                app.images.reset();
                // An empty frame makes the next draw write every cell
                terminal.draw(|_| {})?;
                events = EventStream::new();
                match edited {
                    Ok(t) => {
                        if let Some(Overlay::Composer(c)) = &mut app.overlay {
                            c.prompt.set(&t);
                        }
                    }
                    Err(e) => app.say(format!("editor failed: {e}")),
                }
                app.dirty = true;
            }
            Effect::None => {}
        }
        if app.ended {
            break Outcome::ThreadEnded;
        }
        if app.dirty {
            app.dirty = false;
            let frame = terminal.draw(|f| ui::draw(f, &mut app))?;
            // ratatui cannot write links, so write each link run again inside OSC 8
            if app.overlay.is_none() && !app.prefix_pending && !app.links.is_empty() {
                write_links(&mut stdout(), frame.buffer, &app.links)?;
            }
            if app.images.active() {
                let spots = app.image_spots();
                let bytes = app.images.sync(spots);
                if !bytes.is_empty() {
                    let mut out = stdout();
                    out.write_all(&bytes)?;
                    out.flush()?;
                }
            }
            let shape = app.active_pane().and_then(|p| app.screens.get(&p)).map(|s| s.cursor.shape);
            let mut out = stdout();
            if shape != last_shape {
                if let Some(s) = shape {
                    queue!(out, cursor_style(s))?;
                }
                last_shape = shape;
            }
            if opts.config.ui.mouse && app.pointer() != last_pointer {
                last_pointer = app.pointer();
                write!(out, "\x1b]22;{last_pointer}\x1b\\")?;
            }
            if set_title {
                let title = app.title();
                if title != last_title {
                    write!(out, "\x1b]2;{title}\x1b\\")?;
                    last_title = title;
                }
            }
            for text in app.clipboard.drain(..) {
                let b64 = base64::engine::general_purpose::STANDARD.encode(text);
                write!(out, "\x1b]52;c;{b64}\x07")?;
            }
            out.flush()?;
        }
    };
    if app.attached.is_some() {
        app.send(ClientMsg::Detach);
    }
    if !last_pointer.is_empty() {
        let mut out = stdout();
        let _ = write!(out, "\x1b]22;\x1b\\");
        let _ = out.flush();
    }
    if app.images.active() {
        let mut out = stdout();
        let _ = out.write_all(&images::Images::clear_all());
        let _ = out.flush();
    }
    drop(terminal);
    drop(guard);
    // Give the writer task a moment to send Detach
    tokio::time::sleep(Duration::from_millis(20)).await;
    Ok(outcome)
}

/// Ask a yes or no question and read one key. Esc and ctrl+c answer no
pub fn confirm(question: &str) -> Result<bool> {
    use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
    eprint!("{question} [y/n] ");
    std::io::stderr().flush()?;
    terminal::enable_raw_mode()?;
    let answer = loop {
        match read() {
            Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Char('y' | 'Y') => break Ok(true),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => break Ok(false),
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break Ok(false),
                _ => {}
            },
            Ok(_) => {}
            Err(e) => break Err(e.into()),
        }
    };
    let _ = terminal::disable_raw_mode();
    eprintln!();
    answer
}

/// Size of the controlling terminal, or 80x24
pub fn term_size() -> Size {
    terminal::size().map(|(w, h)| Size::new(w, h)).unwrap_or(Size::new(80, 24))
}

/// Parse a key like "ctrl+space", "enter" or "alt+h", or one in vim notation like "<c-space>", into a protocol key event
pub fn parse_key(spec: &str) -> Result<roboport_proto::KeyEvent> {
    let k = if spec.len() > 1 && spec.starts_with('<') {
        keys::KeySpec::parse(spec)?
    } else {
        keys::KeySpec::parse_plus(spec)?
    };
    keys::to_proto(&crossterm::event::KeyEvent::new(k.code, k.mods)).context("unsupported key")
}
