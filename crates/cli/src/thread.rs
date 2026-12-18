//! The `roboport thread` commands

use std::io::IsTerminal;

use anyhow::{Context, Result, bail};
use roboport_core::config::Config;
use roboport_proto::*;
use roboport_runner::conn::Connection;
use roboport_tui::{Options, Outcome};

use crate::{
    ArchiveCmd, AttachArgs, DoneArgs, NewArgs, ThreadCmd, age, connect, connect_running, render_archive,
    render_archive_record, render_review, status_word,
};

pub(crate) async fn thread(config: Config, cmd: ThreadCmd) -> Result<()> {
    match cmd {
        ThreadCmd::New(a) => new(a, config).await,
        ThreadCmd::Attach(a) => attach_cmd(a, config).await,
        ThreadCmd::Ls => ls().await,
        ThreadCmd::Saved => saved().await,
        ThreadCmd::Restore => restore().await,
        ThreadCmd::Done(a) => done(a).await,
        ThreadCmd::Archive { cmd } => archive(cmd).await,
        ThreadCmd::Kill { target, with_helpers } => kill(target, with_helpers).await,
        ThreadCmd::Fetch { target } => fetch(target).await,
        ThreadCmd::Diff { target } => diff(target).await,
        ThreadCmd::Capture { target } => capture(target).await,
        ThreadCmd::Send { target, text, keys } => send(target, text, keys).await,
    }
}

async fn new(
    NewArgs { prompt, harness, shell, command, name, cwd, detach, vm, no_parent }: NewArgs,
    config: Config,
) -> Result<()> {
    let command = if !command.is_empty() {
        CommandSpec::Argv(command)
    } else if shell {
        CommandSpec::Shell
    } else {
        let p = prompt.join(" ");
        CommandSpec::Harness { name: harness, prompt: (!p.trim().is_empty()).then_some(p) }
    };
    let cwd = match cwd {
        Some(d) => Some(std::fs::canonicalize(&d).with_context(|| format!("directory {}", d.display()))?),
        None => std::env::current_dir().ok(),
    };
    let mut c = connect().await?;
    let isolation = if vm { Isolation::DevVm } else { Isolation::Naked };
    let parent = if no_parent { None } else { own_thread() };
    let req = CreateThread { name, cwd, command, isolation, size: roboport_tui::term_size(), parent };
    let id = c
        .request(&ClientMsg::CreateThread(req), |m| match m {
            ServerMsg::Created(id) => Some(id),
            _ => None,
        })
        .await?;
    if detach || !std::io::stdout().is_terminal() {
        println!("{id}");
    } else {
        attach(c, config, id).await?;
    }
    Ok(())
}

async fn attach_cmd(AttachArgs { target }: AttachArgs, config: Config) -> Result<()> {
    let mut c = connect().await?;
    let threads = list(&mut c).await?;
    let id = match target {
        Some(t) => resolve(&threads, &t)?,
        None => {
            threads
                .iter()
                .filter(|s| Some(s.id) != own_thread())
                .max_by_key(|s| s.last_activity)
                .context("no threads")?
                .id
        }
    };
    attach(c, config, id).await?;
    Ok(())
}

async fn ls() -> Result<()> {
    let Some(c) = connect_running("cli").await else {
        println!("runner is not running");
        return Ok(());
    };
    let mut c = c?;
    let mut threads = list(&mut c).await?;
    threads.sort_by_key(|s| s.id);
    if threads.is_empty() {
        println!("no threads");
    }
    let name_w = threads.iter().map(|s| s.name.chars().count()).max().unwrap_or(4).clamp(4, 40);
    let proj_w = threads.iter().map(|s| s.project.as_deref().unwrap_or("-").len()).max().unwrap_or(7).max(7);
    if !threads.is_empty() {
        println!(
            "{:>4}  {:<8} {:<proj_w$}  {:<name_w$}  {:>6}  {:>5}  TITLE",
            "ID", "STATUS", "PROJECT", "NAME", "PARENT", "IDLE"
        );
    }
    for s in threads {
        let name: String = s.name.chars().take(name_w).collect();
        println!(
            "{:>4}  {:<8} {:<proj_w$}  {:<name_w$}  {:>6}  {:>5}  {}",
            s.id,
            status_word(&s),
            s.project.as_deref().unwrap_or("-"),
            name,
            s.parent.map_or("-".to_string(), |p| p.to_string()),
            age(s.last_activity),
            s.title
        );
    }
    Ok(())
}

async fn saved() -> Result<()> {
    let mut c = connect().await?;
    let (list, _) = saved_request(&mut c, &ClientMsg::ListSaved).await?;
    if list.is_empty() {
        println!("no saved threads");
    }
    for s in &list {
        println!("{:>4}  {:<24}  {:<24}  {}", s.id, s.name, s.mark(), s.cwd.display());
    }
    Ok(())
}

async fn restore() -> Result<()> {
    let mut c = connect().await?;
    let (before, _) = saved_request(&mut c, &ClientMsg::ListSaved).await?;
    let (after, error) = saved_request(&mut c, &ClientMsg::RestoreSaved { ids: Vec::new() }).await?;
    let restored = before.len().saturating_sub(after.len());
    println!("restored {restored} {}", if restored == 1 { "thread" } else { "threads" });
    for s in after.iter().filter(|s| s.devvm) {
        match &s.branch {
            Some(b) => println!("lost DevVM thread '{}': branch {b}", s.name),
            None => println!("lost DevVM thread '{}'", s.name),
        }
    }
    if let Some(e) = error {
        bail!("{e}");
    }
    Ok(())
}

async fn done(DoneArgs { target, undo, recap }: DoneArgs) -> Result<()> {
    let mut c = connect().await?;
    let threads = match &target {
        Some(_) => list(&mut c).await?,
        None => Vec::new(),
    };
    let msg = done_message(&threads, target.as_deref(), own_thread(), undo, recap)?;
    c.send(&msg).await?;
    c.request(&ClientMsg::Ping, |m| matches!(m, ServerMsg::Pong).then_some(())).await?;
    println!("{}", if undo { "done mark removed" } else { "marked done" });
    Ok(())
}

async fn archive(cmd: ArchiveCmd) -> Result<()> {
    let mut c = connect().await?;
    let pick = |m: ServerMsg| match m {
        ServerMsg::Archive(l) => Some(l),
        _ => None,
    };
    match cmd {
        ArchiveCmd::Ls => print!("{}", render_archive(&c.request(&ClientMsg::ListArchive, pick).await?)),
        ArchiveCmd::Add { target } => {
            let sid = resolve(&list(&mut c).await?, &target)?;
            let id = c
                .request(&ClientMsg::ArchiveThread(sid), |m| match m {
                    ServerMsg::Archived(id) => Some(id),
                    _ => None,
                })
                .await?;
            println!("archived thread {sid} as record {id}");
        }
        ArchiveCmd::Show { id } => {
            let list = c.request(&ClientMsg::ShowArchive(id), pick).await?;
            print!("{}", render_archive_record(list.first().context("no such record")?));
        }
        ArchiveCmd::Restore { id } => {
            let sid = c
                .request(&ClientMsg::RestoreArchive(id), |m| match m {
                    ServerMsg::Created(sid) => Some(sid),
                    _ => None,
                })
                .await?;
            println!("restored record {id} as thread {sid}");
        }
        ArchiveCmd::Rm { id } => {
            c.request(&ClientMsg::RemoveArchive(id), pick).await?;
            println!("removed record {id}");
        }
    }
    Ok(())
}

async fn kill(target: String, with_helpers: bool) -> Result<()> {
    let mut c = connect().await?;
    let threads = list(&mut c).await?;
    let id = resolve(&threads, &target)?;
    // The same walk as in the runner, on the list that the runner sent
    let ids = if with_helpers {
        roboport_proto::with_helpers(id, threads.iter().map(|s| (s.id, s.parent)))
    } else {
        vec![id]
    };
    c.send(&ClientMsg::KillThread { id, with_helpers }).await?;
    c.request(&ClientMsg::Ping, |m| matches!(m, ServerMsg::Pong).then_some(())).await?;
    match ids.len() {
        1 => println!("killed thread {id}"),
        n => println!("killed thread {id} and {} helper threads ({n} in all)", n - 1),
    }
    Ok(())
}

async fn fetch(target: String) -> Result<()> {
    let mut c = connect().await?;
    let threads = list(&mut c).await?;
    let id = resolve(&threads, &target)?;
    let msg = c
        .request(&ClientMsg::Fetch(id), |m| match m {
            ServerMsg::Fetched(s) => Some(s),
            _ => None,
        })
        .await?;
    println!("fetched {msg}");
    Ok(())
}

async fn diff(target: String) -> Result<()> {
    let mut c = connect().await?;
    let threads = list(&mut c).await?;
    let id = resolve(&threads, &target)?;
    let review = c
        .request(&ClientMsg::Review(id), |m| match m {
            ServerMsg::Reviewed(r) => Some(r),
            _ => None,
        })
        .await?;
    let tty = std::io::stdout().is_terminal();
    print!("{}", render_review(&review, tty, &target));
    Ok(())
}

async fn capture(target: Option<String>) -> Result<()> {
    let mut c = connect().await?;
    let threads = list(&mut c).await?;
    let id = match target {
        Some(t) => resolve(&threads, &t)?,
        None => threads.iter().max_by_key(|s| s.last_activity).context("no threads")?.id,
    };
    let lines = c
        .request(&ClientMsg::Capture(id), |m| match m {
            ServerMsg::Captured(l) => Some(l),
            _ => None,
        })
        .await?;
    let end = lines.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i + 1);
    for l in &lines[..end] {
        println!("{l}");
    }
    Ok(())
}

async fn send(target: String, text: Option<String>, keys: Vec<String>) -> Result<()> {
    let mut c = connect().await?;
    let threads = list(&mut c).await?;
    let id = resolve(&threads, &target)?;
    let s = threads.iter().find(|s| s.id == id).unwrap();
    let pane = s.active_tab().context("thread has no tab")?.active_pane;
    let mut events = Vec::new();
    for ch in text.unwrap_or_default().chars() {
        let code = if ch == '\n' { KeyCode::Enter } else { KeyCode::Char(ch) };
        events.push(KeyEvent::new(code, 0));
    }
    for k in &keys {
        events.push(roboport_tui::parse_key(k)?);
    }
    for ev in events {
        c.send(&ClientMsg::Input { pane, event: InputEvent::Key(ev) }).await?;
    }
    c.request(&ClientMsg::Ping, |m| matches!(m, ServerMsg::Pong).then_some(())).await?;
    Ok(())
}

/// Sends a message and reads until the answer to a following Ping; returns the last `Saved` list and the error
async fn saved_request(c: &mut Connection, msg: &ClientMsg) -> Result<(Vec<SavedInfo>, Option<String>)> {
    c.send(msg).await?;
    c.send(&ClientMsg::Ping).await?;
    let (mut list, mut error) = (Vec::new(), None);
    loop {
        match c.recv().await? {
            Some(ServerMsg::Saved(l)) => list = l,
            Some(ServerMsg::Error(e)) => error = Some(e),
            Some(ServerMsg::Pong) => return Ok((list, error)),
            Some(_) => {}
            None => bail!("runner closed the connection"),
        }
    }
}

pub(crate) async fn list(c: &mut Connection) -> Result<Vec<ThreadInfo>> {
    c.request(&ClientMsg::ListThreads, |m| match m {
        ServerMsg::Threads(s) => Some(s),
        _ => None,
    })
    .await
}

pub(crate) fn resolve(threads: &[ThreadInfo], target: &str) -> Result<ThreadId> {
    if let Ok(id) = target.parse::<u64>()
        && threads.iter().any(|s| s.id == id)
    {
        return Ok(id);
    }
    let t = target.to_lowercase();
    if let Some(s) = threads.iter().find(|s| s.name.to_lowercase() == t) {
        return Ok(s.id);
    }
    let matches: Vec<&ThreadInfo> = threads.iter().filter(|s| s.name.to_lowercase().starts_with(&t)).collect();
    match matches.as_slice() {
        [one] => Ok(one.id),
        [] => bail!("no thread matches '{target}'"),
        many => bail!(
            "'{target}' matches {} threads: {}",
            many.len(),
            many.iter().map(|s| format!("{} ({})", s.name, s.id)).collect::<Vec<_>>().join(", ")
        ),
    }
}

fn own_thread() -> Option<ThreadId> {
    std::env::var("ROBOPORT_THREAD").ok()?.parse().ok()
}

/// The request for `roboport done`. With a target, the user marks the thread. With no target, an agent
/// in a thread marks its own thread, which is only a hint
pub(crate) fn done_message(
    threads: &[ThreadInfo],
    target: Option<&str>,
    own: Option<ThreadId>,
    undo: bool,
    recap: Option<String>,
) -> Result<ClientMsg> {
    let (thread, hint) = match target {
        Some(t) => (resolve(threads, t)?, false),
        None => (own.context("give a thread, or run this inside a roboport thread")?, true),
    };
    Ok(ClientMsg::MarkDone { thread, done: !undo, hint, recap })
}

async fn attach(c: Connection, config: Config, id: ThreadId) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        bail!("attach needs a terminal");
    }
    if own_thread() == Some(id) {
        bail!("this shell runs inside thread {id}, it cannot attach to itself");
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let opts = Options { config, cwd, attach: Some(id), open_composer: false, project: None };
    let outcome = roboport_tui::run(c, opts).await?;
    match outcome {
        Outcome::Detached => eprintln!("[detached from thread {id}]"),
        Outcome::ThreadEnded => eprintln!("[thread {id} ended]"),
        Outcome::Quit => {}
    }
    Ok(())
}
