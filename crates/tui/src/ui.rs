//! Drawing

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use roboport_core::layout;
use roboport_proto::{self as proto, AgentStatus, Isolation, flags};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Drag, Focus, Hit, Item, Mode};
use crate::commands::Command;
use crate::keys::KeyContext;
use crate::overlay::{self, Field, Overlay};
use crate::theme::th;

fn color(c: proto::Color) -> Color {
    match c {
        proto::Color::Default => Color::Reset,
        proto::Color::Indexed(i) => Color::Indexed(i),
        proto::Color::Rgb(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

fn modifier(f: u16) -> Modifier {
    let mut m = Modifier::empty();
    let pairs = [
        (flags::BOLD, Modifier::BOLD),
        (flags::DIM, Modifier::DIM),
        (flags::ITALIC, Modifier::ITALIC),
        (flags::UNDERLINE | flags::DOUBLE_UNDERLINE | flags::UNDERCURL, Modifier::UNDERLINED),
        (flags::INVERSE, Modifier::REVERSED),
        (flags::HIDDEN, Modifier::HIDDEN),
        (flags::STRIKE, Modifier::CROSSED_OUT),
    ];
    for (a, b) in pairs {
        if f & a != 0 {
            m |= b;
        }
    }
    m
}

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// `done`: the thread is marked done; the icon shows only while the agent is idle
fn status_glyph(app: &App, s: AgentStatus, exit: Option<i32>, done: bool) -> Span<'static> {
    match s {
        AgentStatus::Working => {
            let i = (app.started.elapsed().as_millis() / 80) as usize % SPINNER.len();
            Span::styled(SPINNER[i].to_string(), Style::new().fg(th().working))
        }
        AgentStatus::Waiting => Span::styled("●", Style::new().fg(th().waiting)),
        AgentStatus::Question => Span::styled("?", Style::new().fg(th().question).add_modifier(Modifier::BOLD)),
        AgentStatus::Plan => Span::styled("◆", Style::new().fg(th().attention)),
        AgentStatus::Permission => Span::styled("●", Style::new().fg(th().attention)),
        AgentStatus::Exited if exit.unwrap_or(0) != 0 => Span::styled("✗", Style::new().fg(th().error)),
        AgentStatus::Exited => Span::styled("✓", Style::new().fg(th().ok)),
        AgentStatus::Idle if done => Span::styled("◉", Style::new().fg(th().done)),
        // The default state has no icon; the blank cell keeps the columns in line
        AgentStatus::Idle => Span::raw(" "),
    }
}

/// A status icon with the colors swapped, so it shows on a colored background
fn inverted(glyph: Span<'static>) -> Span<'static> {
    let fg = glyph.style.fg.unwrap_or(th().dim);
    Span::styled(format!(" {} ", glyph.content), glyph.style.fg(fg).bg(Color::Reset).add_modifier(Modifier::REVERSED))
}

/// A button: a color block with the text in the terminal background color
fn button(color: Color) -> Style {
    Style::new().fg(color).bg(Color::Reset).add_modifier(Modifier::REVERSED | Modifier::BOLD)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let full = f.area();
    app.hits.clear();
    app.links.clear();
    app.popup = None;
    let areas = app.areas(full);
    if let Some(r) = areas.sidebar {
        draw_sidebar(f, app, r);
        let sep = Rect::new(r.x + r.width, r.y, 1, r.height);
        let grabbed = matches!(app.drag, Some(Drag::Sidebar));
        let lit = grabbed || app.hover == Some(Hit::SidebarEdge);
        let style =
            if app.focus == Focus::Sidebar || lit { Style::new().fg(th().accent) } else { Style::new().fg(th().dim) };
        for y in sep.y..sep.y + sep.height {
            f.buffer_mut()[(sep.x, y)].set_symbol(if grabbed { "┃" } else { "│" }).set_style(style);
        }
        app.hits.push((sep, Hit::SidebarEdge));
    }
    if let Some(r) = areas.handle {
        for y in r.y..r.y + r.height {
            let (sym, style) =
                if y == r.y { ("»", Style::new().fg(th().accent)) } else { ("│", Style::new().fg(th().dim)) };
            f.buffer_mut()[(r.x, y)].set_symbol(sym).set_style(style);
        }
        app.hits.push((r, Hit::SidebarHandle));
    }
    if let Some(r) = areas.tabbar {
        draw_tabbar(f, app, r);
    }
    draw_panes(f, app, areas.panes);
    // With no sidebar footer, a message shows over the bottom right of the panes
    if areas.sidebar.is_none()
        && let Some((m, _)) = &app.message
    {
        let text = format!(" {} ", truncate(m, areas.panes.width.saturating_sub(2) as usize));
        let w = (text.width() as u16).min(areas.panes.width);
        let r = Rect::new(
            areas.panes.x + areas.panes.width - w,
            areas.panes.y + areas.panes.height.saturating_sub(1),
            w,
            1,
        );
        f.render_widget(Clear, r);
        f.render_widget(Paragraph::new(text).style(Style::new().fg(th().on_accent).bg(th().message)), r);
    }
    if let Some(r) = areas.approval {
        // Dim everything else; the band is the only active part
        let buf = f.buffer_mut();
        for y in full.y..r.y {
            for x in full.x..full.x + full.width {
                let c = &mut buf[(x, y)];
                c.set_style(Style::new().fg(th().dim).add_modifier(Modifier::DIM));
            }
        }
        draw_approval(f, app, r);
        return;
    }
    if app.prefix_pending {
        draw_which_key(f, app, full);
    }
    // A popup takes all clicks, so the parts below it have no hit areas
    if app.overlay.is_some() {
        app.hits.clear();
    }
    match &app.overlay {
        Some(Overlay::Composer(_)) => draw_composer(f, app, full),
        Some(Overlay::Picker(_)) => draw_picker(f, app, full),
        Some(Overlay::Palette(_)) => draw_palette(f, app, full),
        Some(Overlay::Menu(_)) => draw_menu(f, app, full),
        Some(Overlay::Rename(_, buf)) => {
            let r = centered(full, 50, 3);
            app.popup = Some(r);
            f.render_widget(Clear, r);
            let block = popup_block(" Rename thread ");
            let inner = block.inner(r);
            f.render_widget(block, r);
            f.render_widget(Paragraph::new(buf.text.as_str()), inner);
            f.set_cursor_position(Position::new(inner.x + buf.cursor_pos().1, inner.y));
        }
        Some(Overlay::ConfirmKill(id)) => {
            let name = app.threads.get(id).map(|s| s.name.clone()).unwrap_or_default();
            let helpers = app.descendants(*id);
            let mut text = vec![Line::from(format!("Kill thread '{name}'?"))];
            let mut buttons = vec![("[y] kill", 'y')];
            if helpers > 0 {
                let noun = if helpers == 1 { "helper thread" } else { "helper threads" };
                text.push(Line::from(format!("It has {helpers} {noun}.")));
                buttons = vec![("[y] this one", 'y'), ("[a] with helpers", 'a')];
            }
            buttons.push(("[n] cancel", 'n'));
            let r = centered(full, 50, text.len() as u16 + 3);
            app.popup = Some(r);
            f.render_widget(Clear, r);
            f.render_widget(Paragraph::new(text).block(popup_block(" Confirm ")), r);
            button_row(f, app, Rect::new(r.x + 1, r.y + r.height - 2, r.width - 2, 1), &buttons);
        }
        Some(Overlay::Saved(list)) => {
            let n = list.len();
            let noun = if n == 1 { "thread" } else { "threads" };
            let mut text = vec![Line::from(format!("{n} {noun} from before the runner stopped:"))];
            for s in list.iter().take(8) {
                let line: String = roboport_proto::text::clean_inline(&format!("  {}  ({})", s.name, s.mark()));
                text.push(Line::from(line));
            }
            if n > 8 {
                text.push(Line::from(format!("  and {} more", n - 8)));
            }
            text.push(Line::from(""));
            let r = centered(full, 70, text.len() as u16 + 3);
            app.popup = Some(r);
            f.render_widget(Clear, r);
            f.render_widget(Paragraph::new(text).block(popup_block(" Saved threads ")), r);
            let buttons = [("[r] restore", 'r'), ("[d] dismiss", 'd'), ("[Esc] decide later", '\x1b')];
            button_row(f, app, Rect::new(r.x + 1, r.y + r.height - 2, r.width - 2, 1), &buttons);
        }
        Some(Overlay::Help(_)) => draw_help(f, app, full),
        Some(Overlay::Review(_)) => draw_review(f, app, full),
        None => {}
    }
}

/// A row of clickable buttons; each acts like its key
fn button_row(f: &mut Frame, app: &mut App, area: Rect, buttons: &[(&str, char)]) {
    let mut x = area.x;
    for (label, key) in buttons {
        let w = label.width() as u16;
        if x + w > area.x + area.width {
            break;
        }
        let r = Rect::new(x, area.y, w, 1);
        let lit = app.hover == Some(Hit::Key(*key));
        let style = if lit {
            Style::new().fg(th().on_accent).bg(th().key).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(th().key)
        };
        f.render_widget(Paragraph::new(Span::styled(*label, style)), r);
        app.hits.push((r, Hit::Key(*key)));
        x += w + 2;
    }
}

fn draw_menu(f: &mut Frame, app: &mut App, full: Rect) {
    let Some(Overlay::Menu(menu)) = &app.overlay else { return };
    let w = (menu.items.iter().map(|i| i.label.width()).max().unwrap_or(0) + 8).min(full.width as usize) as u16;
    let h = (menu.items.len() as u16 + 2).min(full.height);
    let x = menu.at.0.min(full.width.saturating_sub(w));
    let y = menu.at.1.min(full.height.saturating_sub(h));
    let r = Rect::new(x, y, w, h);
    let rows: Vec<(Rect, char, Line)> = menu
        .items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let style = if i == menu.selected {
                Style::new().bg(th().selection_bg).fg(th().selection_fg)
            } else {
                Style::new()
            };
            let line = Line::from(vec![
                Span::styled(format!(" {} ", item.key), style.fg(th().key).add_modifier(Modifier::BOLD)),
                Span::styled(format!("{:<w$}", item.label, w = (w as usize).saturating_sub(5)), style),
            ]);
            (Rect::new(r.x + 1, r.y + 1 + i as u16, w.saturating_sub(2), 1), item.key, line)
        })
        .collect();
    f.render_widget(Clear, r);
    f.render_widget(popup_block(""), r);
    for (rect, key, line) in rows {
        f.render_widget(Paragraph::new(line), rect);
        app.hits.push((rect, Hit::Key(key)));
    }
    app.popup = Some(r);
}

/// Fixed style, drawn by the IDE outside all panes; the text comes from the runner
fn draw_approval(f: &mut Frame, app: &App, r: Rect) {
    let Some((a, shown)) = app.approvals.first() else { return };
    let mut title = " roboport: approval ".to_string();
    if app.approvals.len() > 1 {
        title = format!(" roboport: approval (1 of {}) ", app.approvals.len());
    }
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .border_style(Style::new().fg(th().attention).add_modifier(Modifier::BOLD))
        .title(Span::styled(title, Style::new().fg(th().attention).add_modifier(Modifier::BOLD)));
    let armed = shown.elapsed() >= crate::app::APPROVAL_ARM;
    let text = crate::app::approval_text(a);
    let last = text.len() - 1;
    let lines: Vec<Line> = text
        .into_iter()
        .enumerate()
        .map(|(i, (wider, t))| {
            let t: String = roboport_proto::text::clean_inline(&t);
            let style = if i == 0 {
                Style::new().add_modifier(Modifier::BOLD)
            } else if wider {
                Style::new().fg(th().attention).add_modifier(Modifier::BOLD)
            } else if i == last {
                if armed { Style::new().fg(th().accent) } else { Style::new().fg(th().dim) }
            } else {
                Style::new()
            };
            Line::from(Span::styled(t, style))
        })
        .collect();
    f.render_widget(Clear, r);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), r);
}

fn popup_block(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(th().accent))
        .title(Span::styled(title, Style::new().add_modifier(Modifier::BOLD)))
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 3, w, h)
}

/// Tag of a DevVM thread in the sidebar: `vm`, `vm:3` (3 commits not fetched), `vm:?` (unknown)
pub fn vm_tag(s: &roboport_proto::ThreadInfo) -> String {
    if s.isolation != Isolation::DevVm {
        return String::new();
    }
    match (&s.branch, s.unfetched) {
        (None, _) | (_, Some(0)) => " vm".into(),
        (Some(_), Some(n)) => format!(" vm:{n}"),
        (Some(_), None) => " vm:?".into(),
    }
}

fn draw_sidebar(f: &mut Frame, app: &mut App, area: Rect) {
    let area = if area.height > 2 {
        let footer = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
        draw_footer(f, app, footer);
        Rect { height: area.height - 1, ..area }
    } else {
        area
    };
    let tree = app.tree_items();
    let items: Vec<&Item> = tree.iter().map(|(it, _)| it).collect();
    let sidebar_focused = app.focus == Focus::Sidebar;
    // Keep the selection visible
    let skip = app.selected.saturating_sub(area.height.saturating_sub(1) as usize);
    for (row, (idx, item)) in items.iter().enumerate().skip(skip).enumerate() {
        if row as u16 >= area.height {
            break;
        }
        let y = area.y + row as u16;
        let line_area = Rect::new(area.x, y, area.width, 1);
        let branch = tree[idx].1.as_str();
        let line = match item {
            Item::Project(p) => {
                // The plus at the right corner shows while the pointer is on the row
                let plus = app.hover == Some(Hit::Sidebar(idx)) || app.hover == Some(Hit::ProjectPlus(idx));
                let folded = app.folded_projects.contains(p);
                // The header of the project view has no fold arrow
                let arrow = match (app.scope.is_some(), folded) {
                    (true, _) => " ",
                    (false, true) => "▸",
                    (false, false) => "▾",
                };
                // A folded project shows the number of thread rows it hides
                let hidden = if folded { app.hidden_in_project(p) } else { 0 };
                let plus_n = if hidden > 0 { format!(" +{hidden}") } else { String::new() };
                let name = truncate(p, area.width.saturating_sub(4 + plus_n.len() as u16) as usize);
                let pad = area.width.saturating_sub(name.width() as u16 + 4 + plus_n.len() as u16);
                let mut spans = vec![Span::styled(
                    format!(" {arrow} {name}"),
                    Style::new().fg(th().project).add_modifier(Modifier::BOLD),
                )];
                if !plus_n.is_empty() {
                    spans.push(Span::styled(plus_n, Style::new().fg(th().dim)));
                }
                spans.push(Span::raw(" ".repeat(pad as usize)));
                if plus {
                    spans.push(Span::styled("+", Style::new().fg(th().accent).add_modifier(Modifier::BOLD)));
                } else {
                    spans.push(Span::raw(" "));
                }
                Line::from(spans)
            }
            Item::Thread(id) => {
                let Some(s) = app.threads.get(id) else {
                    continue;
                };
                let exit = s.tabs.iter().flat_map(|t| &t.panes).find_map(|p| p.exit_code);
                let current = Some(*id) == app.attached;
                let style =
                    if current { Style::new().fg(th().accent).add_modifier(Modifier::BOLD) } else { Style::new() };
                let vm = vm_tag(s);
                let vm = vm.as_str();
                // A folded parent shows the number of hidden helper threads
                let folded =
                    if app.folded.contains(id) { format!(" +{}", app.descendants(*id)) } else { String::new() };
                let lead = branch.width() as u16;
                // A warning mark shows when roboport would not archive this done thread
                let warn = if s.archive_hold.is_some() { " !" } else { "" };
                let name_w =
                    area.width.saturating_sub(4 + lead + (vm.len() + folded.len() + warn.len()) as u16) as usize;
                let name: String = truncate(&s.name, name_w);
                // A bar at the left edge marks the thread on screen
                let edge = if current { Span::styled("▌", Style::new().fg(th().accent)) } else { Span::raw(" ") };
                Line::from(vec![
                    edge,
                    Span::styled(branch.to_string(), Style::new().fg(th().dim)),
                    Span::styled(name, style),
                    Span::styled(vm.to_string(), Style::new().fg(th().dim)),
                    Span::styled(folded, Style::new().fg(th().dim)),
                    Span::styled(warn, Style::new().fg(th().attention).add_modifier(Modifier::BOLD)),
                    Span::raw(" "),
                    status_glyph(app, s.status, exit, s.done.is_some()),
                ])
            }
            Item::More { count, .. } => Line::from(vec![
                Span::styled(format!(" {branch}"), Style::new().fg(th().dim)),
                Span::styled(format!("{count} more..."), Style::new().fg(th().dim).add_modifier(Modifier::ITALIC)),
            ]),
        };
        let mut line_style = Style::new();
        if idx == app.selected && sidebar_focused {
            line_style = line_style.bg(th().selection_bg).fg(th().selection_fg);
        } else if app.hover == Some(Hit::Sidebar(idx)) || app.hover == Some(Hit::ProjectPlus(idx)) {
            line_style = line_style.fg(th().accent).add_modifier(Modifier::BOLD);
        } else if matches!(item, Item::Thread(id) if Some(*id) == app.attached) {
            line_style = line_style.add_modifier(Modifier::BOLD);
        }
        f.render_widget(Paragraph::new(line).style(line_style), line_area);
        if matches!(item, Item::Project(_)) {
            // The hit area stays, so the pointer can find the hidden plus
            let plus = Rect::new(area.x + area.width - 1, y, 1, 1);
            app.hits.push((plus, Hit::ProjectPlus(idx)));
        }
        app.hits.push((line_area, Hit::Sidebar(idx)));
    }
    if items.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(" no threads", Style::new().fg(th().dim)))),
            Rect::new(area.x, area.y, area.width, 1),
        );
    }
}

fn truncate(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_owned();
    }
    let mut out = String::new();
    for c in s.chars() {
        if out.width() + 1 >= w {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

fn draw_tabbar(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(s) = app.thread() else { return };
    let mut x = area.x;
    let mut hits = Vec::new();
    let mut spans = Vec::new();
    let tabs: Vec<_> = s
        .tabs
        .iter()
        .map(|t| {
            let title = t.panes.iter().find(|p| p.id == t.active_pane).map(|p| p.title.as_str()).unwrap_or("");
            let status = t.panes.iter().map(|p| p.status).max().unwrap_or_default();
            let exit = t.panes.iter().find_map(|p| p.exit_code);
            (roboport_proto::title_topic(title).unwrap_or(title).to_owned(), status, exit, t.zoomed.is_some())
        })
        .collect();
    let active = s.active_tab;
    // A tab drag: an insert dims the dragged tab and marks the edge where it goes;
    // a swap colors both tabs and points arrows at each other
    let (lifted, mark_at, swap_pair) = match app.drag {
        Some(Drag::Tab { from, to, swap: true }) if from != to => (None, None, Some((from.min(to), from.max(to)))),
        Some(Drag::Tab { from, to, .. }) if from != to => (Some(from), Some((to, to > from)), None),
        _ => (None, None, None),
    };
    // With 1 tab the bar shows the tab like a window title: plain, with no number
    let single = tabs.len() == 1;
    if let [(title, status, exit, zoomed)] = tabs.as_slice() {
        let mut parts = vec![Span::raw(" ")];
        if *status != AgentStatus::Idle {
            parts.push(status_glyph(app, *status, *exit, false));
            parts.push(Span::raw(" "));
        }
        let mark = if *zoomed { "[z] " } else { "" };
        // Leave room for the "+" and the pane buttons
        let room = area.width.saturating_sub(24) as usize;
        parts.push(Span::raw(format!("{mark}{}", truncate(title, room.saturating_sub(mark.len())))));
        let w = parts.iter().map(|p| p.content.width() as u16).sum::<u16>();
        hits.push((Rect::new(x, area.y, w, 1), Hit::Tab(0)));
        x += w;
        spans.extend(parts);
    }
    for (i, (title, status, exit, zoomed)) in tabs.into_iter().enumerate().filter(|_| !single) {
        if i > 0 {
            spans.push(Span::styled("│", Style::new().fg(th().dim)));
            x += 1;
        }
        let mut style = if i == active {
            Style::new().fg(th().on_accent).bg(th().accent).add_modifier(Modifier::BOLD)
        } else if app.hover == Some(Hit::Tab(i)) {
            Style::new().fg(th().accent).add_modifier(Modifier::UNDERLINED)
        } else {
            Style::new().fg(th().dim)
        };
        let swapping = swap_pair.is_some_and(|(lo, hi)| i == lo || i == hi);
        if swapping {
            style = Style::new().fg(th().on_accent).bg(th().attention).add_modifier(Modifier::BOLD);
        }
        if lifted == Some(i) {
            style = style.add_modifier(Modifier::DIM | Modifier::ITALIC);
        }
        let edge = Style::new().fg(th().attention).add_modifier(Modifier::BOLD);
        let mut parts = Vec::new();
        match mark_at {
            Some((at, false)) if at == i => parts.push(Span::styled("|", edge)),
            _ if swap_pair.is_some_and(|(_, hi)| i == hi) => parts.push(Span::styled("<", style)),
            _ => parts.push(Span::styled(" ", style)),
        }
        // On a colored tab the icon gets its own block, so its color stays visible
        if status != AgentStatus::Idle {
            let glyph = status_glyph(app, status, exit, false);
            if i == active || swapping {
                parts.push(inverted(glyph));
            } else {
                parts.push(glyph);
            }
            parts.push(Span::styled(" ", style));
        }
        let mark = if zoomed { "[z] " } else { "" };
        let label = format!("{} {}{} ", i + 1, mark, truncate(&title, 20));
        match mark_at {
            Some((at, true)) if at == i => {
                parts.push(Span::styled(label.trim_end().to_owned(), style));
                parts.push(Span::styled("|", edge));
            }
            _ if swap_pair.is_some_and(|(lo, _)| i == lo) => {
                parts.push(Span::styled(label.trim_end().to_owned(), style));
                parts.push(Span::styled(">", style));
            }
            _ => parts.push(Span::styled(label, style)),
        }
        let w = parts.iter().map(|p| p.content.width() as u16).sum::<u16>();
        hits.push((Rect::new(x, area.y, w, 1), Hit::Tab(i)));
        x += w;
        spans.extend(parts);
    }
    let lit = |h: Hit| if app.hover == Some(h) { button(th().accent) } else { button(th().dim) };
    if x + 4 <= area.x + area.width {
        // The hit area stays, so the pointer can find the hidden mark
        if x > area.x {
            spans.push(Span::raw(" "));
            x += 1;
        }
        hits.push((Rect::new(x, area.y, 3, 1), Hit::NewTab));
        if app.hover == Some(Hit::NewTab) {
            spans.push(Span::styled(" + ", Style::new().fg(th().accent).add_modifier(Modifier::BOLD)));
        } else {
            spans.push(Span::raw("   "));
        }
        x += 3;
    }
    // Buttons for the active pane, in the free space at the right end; they show when the pointer is there
    let buttons = [
        (Command::SplitRight, " | "),
        (Command::SplitDown, " - "),
        (Command::PaneZoom, " z "),
        (Command::PaneClose, " x "),
    ];
    let bw = buttons.len() as u16 * 4;
    let end = area.x + area.width;
    // One cell stays free between the last tab or "+" and the zone
    if x + 1 + bw <= end {
        let zone = Rect::new(end - bw, area.y, bw, 1);
        spans.push(Span::raw(" ".repeat((zone.x - x) as usize)));
        let open = matches!(app.hover, Some(Hit::ButtonZone | Hit::PaneButton(_)));
        if open {
            for (i, (a, t)) in buttons.into_iter().enumerate() {
                hits.push((Rect::new(zone.x + i as u16 * 4, area.y, 3, 1), Hit::PaneButton(a)));
                spans.push(Span::styled(t, lit(Hit::PaneButton(a))));
                spans.push(Span::raw(" "));
            }
        } else {
            spans.push(Span::styled(format!("{:>w$}", "... ", w = bw as usize), Style::new().fg(th().dim)));
        }
        hits.push((zone, Hit::ButtonZone));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    app.hits.extend(hits);
}

fn draw_panes(f: &mut Frame, app: &mut App, area: Rect) {
    let Some(s) = app.thread().cloned() else {
        if let Some(art) = crate::splash::pick(area) {
            crate::splash::draw(f, area, art, app.started.elapsed(), &app.prefix.label());
            return;
        }
        let text = vec![
            Line::from(""),
            Line::from(Span::styled("roboport", Style::new().fg(th().accent).add_modifier(Modifier::BOLD))),
            Line::from(""),
            Line::from(format!("{}c   start a new thread", app.prefix.label())),
            Line::from(format!("{}?   all keys", app.prefix.label())),
        ];
        let r = centered(area, 40, 6);
        f.render_widget(Paragraph::new(text).centered(), r);
        return;
    };
    let Some(tab) = s.active_tab() else { return };
    let base = roboport_core::Rect::new(0, 0, area.width, area.height);
    let rects = layout::visible_rects(&tab.layout, tab.zoomed, base);
    let to_screen = |r: roboport_core::Rect| Rect::new(area.x + r.x, area.y + r.y, r.w, r.h);
    let active = tab.active_pane;
    let active_rect = rects.iter().find(|(id, _)| *id == active).map(|(_, r)| to_screen(*r));
    let panes_focused =
        app.focus == Focus::Panes && app.overlay.is_none() && !app.prefix_pending && app.approvals.is_empty();

    let buf = f.buffer_mut();
    for (id, r) in &rects {
        let r = to_screen(*r);
        if let Some(screen) = app.screens.get(id) {
            draw_screen(buf, screen, r, &mut app.links);
            if screen.display_offset > 0 {
                let tag = format!("[+{}]", screen.display_offset);
                let x = r.x + r.width.saturating_sub(tag.len() as u16);
                buf.set_string(x, r.y, tag, Style::new().fg(th().on_accent).bg(th().waiting));
            }
        }
        if let Some(p) = tab.panes.iter().find(|p| p.id == *id)
            && let Some(code) = p.exit_code
        {
            let tag = format!(" exited ({code}) - {}x to close ", app.prefix.label());
            let y = r.y + r.height.saturating_sub(1);
            buf.set_string(r.x, y, tag, Style::new().add_modifier(Modifier::REVERSED));
        }
        if let Some(s) = app.search.as_ref().filter(|s| s.pane == *id) {
            draw_search(buf, s, app.screens.get(id).and_then(|sc| sc.search), r);
        }
        app.hits.push((r, Hit::Pane(*id, r)));
    }

    // Separators, highlighted next to the active pane
    let seps = layout::visible_separators(&tab.layout, tab.zoomed, base);
    let arms = separator_arms(&seps);
    for sep in seps {
        for i in 0..sep.len {
            let (x, y) = if sep.vertical { (sep.x, sep.y + i) } else { (sep.x + i, sep.y) };
            let bits = arms.get(&(x, y)).copied().unwrap_or(0);
            let (x, y) = (area.x + x, area.y + y);
            let near = active_rect.is_some_and(|a| {
                let grown = Rect::new(a.x.saturating_sub(1), a.y.saturating_sub(1), a.width + 2, a.height + 2);
                grown.contains(Position::new(x, y))
            });
            let this = Hit::Split { first: sep.first, second: sep.second, vertical: sep.vertical };
            let lit = app.hover == Some(this);
            let grabbed = lit && app.drag.is_some();
            let style =
                if lit || (near && rects.len() > 1) { Style::new().fg(th().accent) } else { Style::new().fg(th().dim) };
            buf[(x, y)].set_symbol(separator_glyph(bits, grabbed)).set_style(style);
        }
        // A horizontal separator that starts at the sidebar edge joins it
        if !sep.vertical && sep.x == 0 && area.x > 0 {
            let edge = &mut buf[(area.x - 1, area.y + sep.y)];
            match edge.symbol() {
                "│" => edge.set_symbol("├"),
                "┃" => edge.set_symbol("┣"),
                _ => edge,
            };
        }
        let r = if sep.vertical {
            Rect::new(area.x + sep.x, area.y + sep.y, 1, sep.len)
        } else {
            Rect::new(area.x + sep.x, area.y + sep.y, sep.len, 1)
        };
        app.hits.push((r, Hit::Split { first: sep.first, second: sep.second, vertical: sep.vertical }));
    }

    if panes_focused
        && let Some(s) = &app.search
        && s.editing
        && let Some(r) = active_rect
    {
        let info = app.screens.get(&active).and_then(|sc| sc.search);
        let width = r.width as usize - search_tail(&s.buf.text, info, r.width as usize).len();
        let (_, col) = search_view(&s.buf.text, s.buf.cursor, width);
        f.set_cursor_position(Position::new(
            r.x + col.min(r.width.saturating_sub(1)),
            r.y + r.height.saturating_sub(1),
        ));
    } else if panes_focused
        && app.search.is_none()
        && let (Some(r), Some(screen)) = (active_rect, app.screens.get(&active))
        && screen.cursor.visible
        && screen.cursor.col < r.width
        && screen.cursor.row < r.height
    {
        f.set_cursor_position(Position::new(r.x + screen.cursor.col, r.y + screen.cursor.row));
    }
}

/// The search field on the last row of the pane
fn draw_search(buf: &mut Buffer, s: &crate::app::SearchUi, info: Option<roboport_proto::SearchInfo>, r: Rect) {
    if r.height == 0 || r.width < 4 {
        return;
    }
    let y = r.y + r.height - 1;
    let style = Style::new().fg(th().on_accent).bg(th().message);
    for x in r.x..r.x + r.width {
        buf[(x, y)].set_symbol(" ").set_style(style);
    }
    let w = r.width as usize;
    let tail = search_tail(&s.buf.text, info, w);
    let (field, _) = search_view(&s.buf.text, s.buf.cursor, w - tail.len());
    buf.set_string(r.x, y, field, style);
    buf.set_string(r.x + r.width - tail.len() as u16, y, tail, style.add_modifier(Modifier::BOLD));
}

/// The match count at the right end of the search field, or "" if there is no room
fn search_tail(query: &str, info: Option<roboport_proto::SearchInfo>, width: usize) -> String {
    let state = match info {
        _ if query.is_empty() => String::new(),
        Some(i) if i.total > 0 => format!(" {}/{} ", i.current, i.total),
        Some(_) => " no match ".to_owned(),
        None => String::new(),
    };
    if state.len() + 4 < width { state } else { String::new() }
}

/// The part of the search field to show, and the cursor column in it
///
/// The field text starts with "/". The text scrolls so that the cursor stays visible.
fn search_view(query: &str, cursor: usize, width: usize) -> (String, u16) {
    let full = format!("/{query}");
    let cur_col = 1 + query[..cursor].width();
    let skip = (cur_col + 1).saturating_sub(width);
    let mut skipped = 0;
    let mut shown = String::new();
    let mut used = 0;
    for ch in full.chars() {
        let cw = ch.width().unwrap_or(0);
        if skipped < skip {
            skipped += cw;
        } else if used + cw <= width {
            shown.push(ch);
            used += cw;
        } else {
            break;
        }
    }
    (shown, (cur_col - skipped) as u16)
}

const ARM_UP: u8 = 1;
const ARM_DOWN: u8 = 2;
const ARM_LEFT: u8 = 4;
const ARM_RIGHT: u8 = 8;

/// Line arms of each separator cell, including the ones where another separator joins
fn separator_arms(seps: &[layout::Separator]) -> std::collections::HashMap<(u16, u16), u8> {
    let mut arms = std::collections::HashMap::new();
    for sep in seps {
        for i in 0..sep.len {
            let (cell, bits) = if sep.vertical {
                ((sep.x, sep.y + i), ARM_UP | ARM_DOWN)
            } else {
                ((sep.x + i, sep.y), ARM_LEFT | ARM_RIGHT)
            };
            arms.insert(cell, bits);
        }
    }
    // A separator that ends on another one adds an arm to the cell it touches
    for sep in seps {
        let (before, after, bb, ba) = if sep.vertical {
            (sep.y.checked_sub(1).map(|y| (sep.x, y)), Some((sep.x, sep.y + sep.len)), ARM_DOWN, ARM_UP)
        } else {
            (sep.x.checked_sub(1).map(|x| (x, sep.y)), Some((sep.x + sep.len, sep.y)), ARM_RIGHT, ARM_LEFT)
        };
        if let Some(bits) = before.and_then(|c| arms.get_mut(&c)) {
            *bits |= bb;
        }
        if let Some(bits) = after.and_then(|c| arms.get_mut(&c)) {
            *bits |= ba;
        }
    }
    arms
}

fn separator_glyph(bits: u8, heavy: bool) -> &'static str {
    const LIGHT: [&str; 16] = ["│", "│", "│", "│", "─", "┘", "┐", "┤", "─", "└", "┌", "├", "─", "┴", "┬", "┼"];
    const HEAVY: [&str; 16] = ["┃", "┃", "┃", "┃", "━", "┛", "┓", "┫", "━", "┗", "┏", "┣", "━", "┻", "┳", "╋"];
    let table = if heavy { &HEAVY } else { &LIGHT };
    table[(bits & 15) as usize]
}

fn draw_screen(
    buf: &mut Buffer,
    screen: &crate::screen::PaneScreen,
    r: Rect,
    links: &mut Vec<(u16, u16, u16, String)>,
) {
    for (row, line) in screen.lines.iter().enumerate() {
        if row as u16 >= r.height {
            break;
        }
        let y = r.y + row as u16;
        for (col, cell) in line.iter().enumerate() {
            if col as u16 >= r.width {
                break;
            }
            let x = r.x + col as u16;
            let out = &mut buf[(x, y)];
            if cell.flags & flags::WIDE_SPACER != 0 {
                out.set_symbol(" ");
                continue;
            }
            if cell.ch == roboport_proto::image::PLACEHOLDER {
                // The image is drawn under the cell by the real terminal
                out.set_symbol(" ");
                out.fg = color(proto::Color::Default);
                out.bg = color(cell.bg);
                out.modifier = Modifier::empty();
                continue;
            }
            if cell.flags & flags::WIDE != 0 && col as u16 + 1 >= r.width {
                // A wide char cut at the pane edge would spill into the neighbor
                out.set_symbol(" ");
            } else if let Some(extra) = &cell.extra {
                let mut s = String::from(cell.ch);
                s.push_str(extra);
                out.set_symbol(&s);
            } else {
                out.set_char(cell.ch);
            }
            out.fg = color(cell.fg);
            out.bg = color(cell.bg);
            out.modifier = modifier(cell.flags);
            if cell.flags & flags::MATCH != 0 {
                // The current match has the selection colors swapped
                let (bg, fg) = (th().selection_bg, th().selection_fg);
                let (bg, fg) = if cell.flags & flags::MATCH_CURRENT != 0 { (fg, bg) } else { (bg, fg) };
                out.bg = bg;
                out.fg = fg;
                out.modifier.remove(Modifier::REVERSED);
            }
            // Join neighbor cells with the same link into one run
            if let Some(url) = &cell.link {
                match links.last_mut() {
                    Some((lx, ly, lw, lu)) if *ly == y && *lx + *lw == x && lu == url => *lw += 1,
                    _ => links.push((x, y, 1, url.clone())),
                }
            }
        }
    }
}

/// What a click or drag on a part of the IDE does
fn hint(h: Hit, app: &App) -> Option<&'static str> {
    match h {
        Hit::SidebarEdge => Some("drag: width, 2 clicks: hide"),
        Hit::Split { .. } => Some("drag: resize"),
        Hit::Sidebar(i) => match app.items().get(i) {
            Some(Item::Project(_)) => Some("click: fold or unfold"),
            _ => Some("click: open"),
        },
        Hit::Tab(_) => Some("click: open tab, middle-click: close"),
        Hit::NewTab => Some("click: new tab"),
        Hit::ProjectPlus(_) => Some("click: new thread in the project"),
        Hit::PaneButton(Command::SplitRight) => Some("split right"),
        Hit::PaneButton(Command::SplitDown) => Some("split down"),
        Hit::PaneButton(Command::PaneZoom) => Some("zoom pane"),
        Hit::PaneButton(_) => Some("close pane"),
        Hit::ButtonZone
        | Hit::SidebarHandle
        | Hit::Pane(..)
        | Hit::Key(_)
        | Hit::PickerRow(_)
        | Hit::ComposerField(_) => None,
    }
}

/// Last sidebar row: the latest message, or the roboport name
fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let w = area.width.saturating_sub(1) as usize;
    let hint = app.hover.and_then(|h| hint(h, app));
    let line = match &app.message {
        Some((m, _)) => Line::from(Span::styled(format!(" {}", truncate(m, w)), Style::new().fg(th().message))),
        None if hint.is_none() && app.selected_note().is_some() => Line::from(Span::styled(
            format!(" {}", truncate(&app.selected_note().unwrap_or_default(), w)),
            Style::new().fg(th().dim),
        )),
        None if hint.is_some() => {
            Line::from(Span::styled(format!(" {}", truncate(hint.unwrap_or_default(), w)), Style::new().fg(th().dim)))
        }
        None => Line::from(vec![
            Span::styled(" roboport", Style::new().fg(th().dim).add_modifier(Modifier::BOLD)),
            Span::styled(concat!(" v", env!("CARGO_PKG_VERSION")), Style::new().fg(th().dim)),
        ]),
    };
    f.render_widget(Paragraph::new(line), area);
}

fn draw_which_key(f: &mut Frame, app: &App, full: Rect) {
    let items = app.keymap.rows(KeyContext::Prefix, |c| app.can_run(c));
    // A list taller than the screen goes into more columns
    let max_rows = full.height.saturating_sub(2).max(1) as usize;
    let per_col = items.len().div_ceil(items.len().div_ceil(max_rows).max(1)).max(1);
    let cols: Vec<(usize, Vec<Line>)> = items
        .chunks(per_col)
        .map(|chunk| {
            let key_w = chunk.iter().map(|(k, _)| k.width()).max().unwrap_or(1);
            let lines: Vec<Line> = chunk
                .iter()
                .map(|(k, l)| {
                    Line::from(vec![
                        Span::styled(format!("{k:>key_w$}"), Style::new().fg(th().key).add_modifier(Modifier::BOLD)),
                        Span::raw("  "),
                        Span::raw(l.as_str()),
                    ])
                })
                .collect();
            let w = lines.iter().map(|l| l.width()).max().unwrap_or(0) + 2;
            (w, lines)
        })
        .collect();
    let w = (cols.iter().map(|(w, _)| *w as u16).sum::<u16>() + 2).min(full.width);
    let h = (per_col as u16 + 2).min(full.height);
    let r = Rect::new(full.width - w, full.height.saturating_sub(h), w, h);
    f.render_widget(Clear, r);
    let title = format!(" {} ", app.prefix.label());
    let block = popup_block(&title);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let mut x = inner.x;
    for (cw, lines) in cols {
        let end = inner.x + inner.width;
        if x >= end {
            break;
        }
        f.render_widget(Paragraph::new(lines), Rect::new(x, inner.y, (cw as u16).min(end - x), inner.height));
        x += cw as u16;
    }
}

/// Help lines of one key context: a bold title, then a row per command or group
fn help_lines(app: &App, title: String, ctx: KeyContext) -> Vec<Line<'static>> {
    let rows = app.keymap.rows(ctx, |c| app.can_run(c));
    if rows.is_empty() {
        return Vec::new();
    }
    let key_w = rows.iter().map(|(k, _)| k.width()).max().unwrap_or(1);
    let mut lines = vec![Line::from(Span::styled(title, Style::new().add_modifier(Modifier::BOLD)))];
    for (k, l) in rows {
        lines.push(Line::from(vec![Span::styled(format!("  {k:<key_w$}  "), Style::new().fg(th().key)), Span::raw(l)]));
    }
    lines
}

fn draw_help(f: &mut Frame, app: &mut App, full: Rect) {
    let p = app.prefix.label();
    let mut lines = help_lines(app, format!("After {p}:"), KeyContext::Prefix);
    lines.push(Line::from(""));
    lines.extend(help_lines(app, "Direct keys:".into(), KeyContext::Global));
    if app.mode == Mode::Ide {
        lines.push(Line::from(""));
        lines.extend(help_lines(app, "Sidebar keys:".into(), KeyContext::Sidebar));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("Mouse:", Style::new().add_modifier(Modifier::BOLD))));
    lines.push(Line::from("  click, drag lines and the sidebar edge, right-click a thread"));
    let w = lines.iter().map(|l| l.width()).max().unwrap_or(0) as u16 + 4;
    let h = (lines.len() as u16 + 2).min(full.height);
    let r = centered(full, w, h);
    // Keep the last line at the bottom edge at most
    let max = (lines.len() as u16).saturating_sub(h.saturating_sub(2));
    let scroll = match &mut app.overlay {
        Some(Overlay::Help(s)) => {
            *s = (*s).min(max);
            *s
        }
        _ => 0,
    };
    app.popup = Some(r);
    f.render_widget(Clear, r);
    let title = if max > 0 { " Keys (j/k to scroll) ".to_owned() } else { " Keys ".to_owned() };
    let block = popup_block(&title);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let area = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(1), inner.height);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), area);
}

fn draw_review(f: &mut Frame, app: &mut App, full: Rect) {
    use roboport_proto::text::DiffLine;
    let Some(Overlay::Review(v)) = &mut app.overlay else {
        return;
    };
    let w = (full.width * 9 / 10).max(20).min(full.width);
    let h = (full.height * 8 / 10).max(8).min(full.height);
    let r = centered(full, w, h);
    let title = format!(" {}  {}..{} ", v.review.branch, v.review.base, v.review.tip);
    let block = popup_block(&title);
    let inner = block.inner(r);
    f.render_widget(Clear, r);
    f.render_widget(block, r);
    let body_h = inner.height.saturating_sub(2) as usize;
    v.scroll = v.scroll.min(v.lines.len().saturating_sub(body_h.max(1)));
    let mut rows: Vec<Line> =
        vec![Line::from(Span::styled(truncate(&v.summary(), inner.width as usize), Style::new().fg(th().dim)))];
    for (text, kind) in v.lines.iter().skip(v.scroll).take(body_h) {
        let style = match kind {
            Some(DiffLine::Add) => Style::new().fg(th().ok),
            Some(DiffLine::Del) => Style::new().fg(th().error),
            Some(DiffLine::Hunk) => Style::new().fg(th().accent),
            Some(DiffLine::Header) => Style::new().add_modifier(Modifier::BOLD),
            _ => Style::new(),
        };
        // No control character reaches the terminal, whatever the text holds
        let shown: String =
            text.chars().map(|c| if roboport_proto::text::is_unsafe_inline(c) { ' ' } else { c }).collect();
        rows.push(Line::from(Span::styled(truncate(&shown, inner.width as usize), style)));
    }
    f.render_widget(Paragraph::new(rows), Rect::new(inner.x, inner.y, inner.width, inner.height.saturating_sub(1)));
    let help = "enter fetch  esc close  j/k PgUp/PgDn scroll  g/G top/bottom";
    f.render_widget(
        Paragraph::new(Span::styled(truncate(help, inner.width as usize), Style::new().fg(th().key))),
        Rect::new(inner.x, inner.y + inner.height.saturating_sub(1), inner.width, 1),
    );
    app.popup = Some(r);
}

fn draw_composer(f: &mut Frame, app: &mut App, full: Rect) {
    let Some(Overlay::Composer(c)) = &app.overlay else {
        return;
    };
    let w = (full.width * 7 / 10).clamp(40, 100).min(full.width);
    let prompt_h = 6u16;
    let h = (prompt_h + 2 + 4 + 3 + 3).min(full.height);
    let r = centered(full, w, h);
    let mut new_hits = Vec::new();
    f.render_widget(Clear, r);
    let block = popup_block(" New thread ");
    let inner = block.inner(r);
    f.render_widget(block, r);

    let label = |name: &str, field: Field| {
        let style = if c.field == field {
            Style::new().fg(th().accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(th().dim)
        };
        Span::styled(format!("{name:<11}"), style)
    };
    let mut y = inner.y;
    // Prompt
    let prompt_area = Rect::new(inner.x, y + 1, inner.width, prompt_h);
    new_hits.push((Rect::new(inner.x, y, inner.width, prompt_h + 1), Hit::ComposerField(Field::Prompt)));
    f.render_widget(Paragraph::new(Line::from(label("Prompt", Field::Prompt))), Rect::new(inner.x, y, inner.width, 1));
    let pblock = Block::bordered().border_type(BorderType::Rounded).border_style(if c.field == Field::Prompt {
        Style::new().fg(th().accent)
    } else {
        Style::new().fg(th().dim)
    });
    let pin = pblock.inner(prompt_area);
    f.render_widget(pblock, prompt_area);
    let (crow, ccol) = c.prompt.cursor_pos();
    let scroll = crow.saturating_sub(pin.height.saturating_sub(1));
    f.render_widget(Paragraph::new(c.prompt.text.as_str()).scroll((scroll, 0)), pin);
    if c.prompt.text.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled("What should the agent do? (optional)", Style::new().fg(th().dim))),
            pin,
        );
    }
    y += 1 + prompt_h;

    let choice = |v: &str, active: bool| {
        if active {
            Span::styled(format!("< {v} >"), Style::new().add_modifier(Modifier::BOLD))
        } else {
            Span::raw(format!("  {v}  "))
        }
    };
    let iso = match c.isolation {
        Isolation::Naked => "naked",
        Isolation::DevVm => "devvm",
    };
    let mut rows = vec![
        Line::from(vec![label("Harness", Field::Harness), choice(&c.harnesses[c.harness], c.field == Field::Harness)]),
        Line::from(vec![label("Isolation", Field::Isolation), choice(iso, c.field == Field::Isolation)]),
        Line::from(vec![Span::styled(format!("{:<11}", "Runner"), Style::new().fg(th().dim)), Span::raw("  local")]),
        Line::from(vec![label("Directory", Field::Dir), Span::raw("  "), Span::raw(c.dir.text.as_str())]),
        Line::from(vec![label("Name", Field::Name), Span::raw("  "), Span::raw(c.name.text.as_str())]),
    ];
    if let Some((name, summary)) = c.project_settings() {
        rows.push(Line::from(vec![
            Span::styled(format!("{:<11}", "Project"), Style::new().fg(th().dim)),
            Span::raw(format!("  {name}: {summary}")),
        ]));
    }
    f.render_widget(Paragraph::new(rows), Rect::new(inner.x, y, inner.width, 6));
    for (i, field) in [(0, Field::Harness), (1, Field::Isolation), (3, Field::Dir), (4, Field::Name)] {
        new_hits.push((Rect::new(inner.x, y + i, inner.width, 1), Hit::ComposerField(field)));
    }
    let footer_y = inner.y + inner.height.saturating_sub(1);
    let footer = match &c.error {
        Some(e) => Line::from(Span::styled(e.clone(), Style::new().fg(th().error))),
        None => Line::from(Span::styled(
            "enter start  tab field  ←/→ choose  alt+enter newline  ctrl+g $EDITOR  esc cancel",
            Style::new().fg(th().dim),
        )),
    };
    f.render_widget(Paragraph::new(footer).wrap(Wrap { trim: true }), Rect::new(inner.x, footer_y, inner.width, 1));

    // Project folders that match the Dir text, over the rows below
    let matches = c.dir_matches();
    if c.field == Field::Dir && !matches.is_empty() {
        let x = inner.x + 13;
        let top = y + 4;
        let rows = (matches.len() as u16).min(8).min(full.y + full.height - top);
        let list = Rect::new(x, top, inner.width.saturating_sub(13), rows);
        f.render_widget(Clear, list);
        let skip = c.dir_sel.saturating_sub(rows as usize - 1);
        for (i, p) in matches.iter().enumerate().skip(skip).take(rows as usize) {
            let style = if i == c.dir_sel {
                Style::new().bg(th().accent).fg(th().on_accent)
            } else {
                Style::new().bg(th().popup_bg)
            };
            let line = Line::from(vec![
                Span::raw(format!(" {} ", p.label)),
                Span::styled(format!(" {}", p.path.display()), Style::new().fg(th().dim)),
            ]);
            let row = Rect::new(x, top + (i - skip) as u16, list.width, 1);
            f.render_widget(Paragraph::new(line).style(style), row);
        }
    }

    let popup = r;
    match c.field {
        Field::Prompt => {
            let row = crow - scroll;
            f.set_cursor_position(Position::new(pin.x + ccol.min(pin.width.saturating_sub(1)), pin.y + row));
        }
        Field::Dir => f.set_cursor_position(Position::new(inner.x + 13 + c.dir.cursor_pos().1, y + 3)),
        Field::Name => f.set_cursor_position(Position::new(inner.x + 13 + c.name.cursor_pos().1, y + 4)),
        _ => {}
    }
    app.popup = Some(popup);
    app.hits.extend(new_hits);
}

fn draw_picker(f: &mut Frame, app: &mut App, full: Rect) {
    let Some(Overlay::Picker(p)) = &app.overlay else {
        return;
    };
    let list = overlay::filter(app.threads.values(), &p.query.text);
    let h = (list.len() as u16 + 4).clamp(6, full.height.saturating_sub(4).max(6));
    let r = centered(full, 70, h);
    app.popup = Some(r);
    f.render_widget(Clear, r);
    let block = popup_block(" Find thread ");
    let inner = block.inner(r);
    f.render_widget(block, r);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("> ", Style::new().fg(th().message)),
            Span::raw(p.query.text.as_str()),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    f.set_cursor_position(Position::new(inner.x + 2 + p.query.cursor_pos().1, inner.y));
    let rows = inner.height.saturating_sub(1) as usize;
    let skip = p.selected.saturating_sub(rows.saturating_sub(1));
    let mut new_hits = Vec::new();
    for (i, s) in list.iter().enumerate().skip(skip).take(rows) {
        let y = inner.y + 1 + (i - skip) as u16;
        new_hits.push((Rect::new(inner.x, y, inner.width, 1), Hit::PickerRow(i)));
        let exit = s.tabs.iter().flat_map(|t| &t.panes).find_map(|p| p.exit_code);
        let mut spans =
            vec![status_glyph(app, s.status, exit, s.done.is_some()), Span::raw(" "), Span::raw(overlay::label(s))];
        if let Some(parent) = s.parent.and_then(|p| app.threads.get(&p)) {
            spans.push(Span::styled(format!("  in {}", parent.name), Style::new().fg(th().dim)));
        }
        if let Some(topic) = roboport_proto::title_topic(&s.title).filter(|t| *t != s.name) {
            spans.push(Span::styled(format!("  {topic}"), Style::new().fg(th().dim)));
        }
        let style =
            if i == p.selected { Style::new().bg(th().selection_bg).fg(th().selection_fg) } else { Style::new() };
        f.render_widget(Paragraph::new(Line::from(spans)).style(style), Rect::new(inner.x, y, inner.width, 1));
    }
    app.hits.extend(new_hits);
}

fn draw_palette(f: &mut Frame, app: &mut App, full: Rect) {
    let Some(Overlay::Palette(p)) = &app.overlay else {
        return;
    };
    let list = app.palette_items(&p.query.text);
    let h = (list.len() as u16 + 3).clamp(6, full.height.saturating_sub(4).max(6));
    let r = centered(full, 70, h);
    app.popup = Some(r);
    f.render_widget(Clear, r);
    let block = popup_block(" Commands ");
    let inner = block.inner(r);
    f.render_widget(block, r);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("> ", Style::new().fg(th().message)),
            Span::raw(p.query.text.as_str()),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    f.set_cursor_position(Position::new(inner.x + 2 + p.query.cursor_pos().1, inner.y));
    let rows = inner.height.saturating_sub(1) as usize;
    let skip = p.selected.saturating_sub(rows.saturating_sub(1));
    let mut new_hits = Vec::new();
    for (i, cmd) in list.iter().enumerate().skip(skip).take(rows) {
        let y = inner.y + 1 + (i - skip) as u16;
        let row = Rect::new(inner.x, y, inner.width, 1);
        new_hits.push((row, Hit::PickerRow(i)));
        let title = cmd.title();
        let key = app.key_label(*cmd).unwrap_or_default();
        let gap = (inner.width as usize).saturating_sub(1 + title.width() + key.width() + 1).max(1);
        let selected = i == p.selected;
        let style = if selected { Style::new().bg(th().selection_bg).fg(th().selection_fg) } else { Style::new() };
        let key_style = if selected { style } else { Style::new().fg(th().key) };
        let line = Line::from(vec![
            Span::raw(format!(" {title}")),
            Span::raw(" ".repeat(gap)),
            Span::styled(key, key_style),
            Span::raw(" "),
        ]);
        f.render_widget(Paragraph::new(line).style(style), row);
    }
    if list.is_empty() {
        let row = Rect::new(inner.x, inner.y + 1, inner.width, 1);
        f.render_widget(Paragraph::new(Span::styled(" no command matches", Style::new().fg(th().dim))), row);
    }
    app.hits.extend(new_hits);
}

#[cfg(test)]
mod separator_tests {
    use super::*;

    #[test]
    fn vertical_separator_joins_horizontal_one() {
        let sep = |x, y, len, vertical| layout::Separator { x, y, len, vertical, first: 0, second: 1 };
        let seps = [sep(0, 5, 20, false), sep(10, 6, 8, true)];
        let arms = separator_arms(&seps);
        assert_eq!(separator_glyph(arms[&(10, 5)], false), "┬");
        assert_eq!(separator_glyph(arms[&(9, 5)], false), "─");
        assert_eq!(separator_glyph(arms[&(10, 6)], false), "│");
    }
}

#[cfg(test)]
mod search_view_tests {
    use super::*;

    #[test]
    fn short_query_is_not_scrolled() {
        assert_eq!(search_view("abc", 3, 20), ("/abc".to_owned(), 4));
        assert_eq!(search_view("abc", 1, 20), ("/abc".to_owned(), 2));
    }

    #[test]
    fn wide_query_keeps_the_end_visible() {
        let q = "abcdefghijklmnopqrstuvwxyz";
        let (shown, col) = search_view(q, q.len(), 10);
        assert_eq!(shown, "rstuvwxyz");
        assert_eq!(col, 9);
        assert!(shown.width() < 10);
    }

    #[test]
    fn cursor_in_the_middle_stays_visible() {
        let q = "abcdefghijklmnopqrstuvwxyz";
        let (shown, col) = search_view(q, 15, 10);
        assert!(usize::from(col) < 10);
        assert_eq!(shown.chars().nth(col as usize), Some('p'));
    }

    #[test]
    fn wide_characters_do_not_break_the_cursor() {
        let q = "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30b9}\u{30c8}";
        let (shown, col) = search_view(q, q.len(), 7);
        assert!(shown.width() <= 7);
        assert!(col < 7);
        assert!(shown.ends_with('\u{30c8}'));
    }

    #[test]
    fn tail_hides_in_a_narrow_pane() {
        let info = Some(roboport_proto::SearchInfo { current: 1, total: 3 });
        assert_eq!(search_tail("a", info, 30), " 1/3 ");
        assert_eq!(search_tail("a", info, 8), "");
        assert_eq!(search_tail("", info, 30), "");
    }
}
