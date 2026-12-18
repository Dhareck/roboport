mod complete;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{ArgValueCompleter, CompleteEnv};
use roboport_core::config::Config;
use roboport_proto::*;
use roboport_runner::conn::{self, Connection};
use roboport_tui::{Options, Outcome};

/// A multiplexer for coding agents
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start a new thread and attach to it (short for `thread new`)
    New(NewArgs),
    /// Attach to a thread (short for `thread attach`)
    #[command(alias = "a")]
    Attach(AttachArgs),
    /// Mark a thread as done (short for `thread done`)
    Done(DoneArgs),
    /// Manage threads
    #[command(alias = "t")]
    Thread {
        #[command(subcommand)]
        cmd: ThreadCmd,
    },
    /// Open the IDE for the project of this folder, or of the last thread you looked at
    #[command(alias = "p")]
    Project {
        #[command(subcommand)]
        cmd: Option<ProjectCmd>,
    },
    /// Manage the runner daemon
    Runner {
        #[command(subcommand)]
        cmd: RunnerCmd,
    },
    /// Print the script that adds tab completion to a shell
    Completions { shell: complete::Shell },
    /// Manage secrets for DevVMs (encrypted with systemd-creds)
    Secret {
        #[command(subcommand)]
        cmd: SecretCmd,
    },
    /// Manage DevVM images
    Devvm {
        #[command(subcommand)]
        cmd: DevvmCmd,
    },
}

#[derive(Args)]
struct NewArgs {
    /// First prompt for the agent
    prompt: Vec<String>,
    /// Harness preset from the config
    #[arg(short = 'H', long, default_value = "claude")]
    harness: String,
    /// Start a plain shell instead of an agent
    #[arg(short, long, conflicts_with = "harness")]
    shell: bool,
    /// Run this command instead of a harness (after --)
    #[arg(last = true)]
    command: Vec<String>,
    #[arg(short, long)]
    name: Option<String>,
    /// Working directory (default: current directory)
    #[arg(short = 'C', long)]
    cwd: Option<PathBuf>,
    /// Do not attach, print the thread id
    #[arg(short, long)]
    detach: bool,
    /// Run in a DevVM (microVM) instead of directly on this machine
    #[arg(long)]
    vm: bool,
    /// Inside a roboport thread: show the new thread at the top level, not under this thread
    #[arg(long)]
    no_parent: bool,
}

#[derive(Args)]
struct AttachArgs {
    /// Default: the most recently active thread
    #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
    target: Option<String>,
}

#[derive(Args)]
struct DoneArgs {
    /// Default: the thread that this shell runs in
    #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
    target: Option<String>,
    /// Remove the done mark
    #[arg(long)]
    undo: bool,
    /// A short text for the user; an agent can say what it did
    #[arg(long)]
    recap: Option<String>,
}

#[derive(Subcommand)]
enum ThreadCmd {
    /// Start a new thread and attach to it
    New(NewArgs),
    /// Attach to a thread (default: the most recently active one)
    #[command(alias = "a")]
    Attach(AttachArgs),
    /// List threads
    #[command(alias = "list")]
    Ls,
    /// List the threads that the last runner saved before it stopped
    Saved,
    /// Start the saved threads again; DevVM threads cannot start again
    Restore,
    /// Mark a thread as done, so it goes into the "N more..." line (without a target: this thread)
    Done(DoneArgs),
    /// Kill a thread and its processes
    Kill {
        #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
        target: String,
        /// Also kill the threads that this thread started, and theirs
        #[arg(long)]
        with_helpers: bool,
    },
    /// Print the screen of a thread's active pane
    Capture {
        #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
        target: Option<String>,
    },
    /// Copy the branch of a DevVM thread into your repo (roboport/<name>-<id>)
    Fetch {
        #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
        target: String,
    },
    /// Show the diff stat and the diff of a DevVM thread branch, read from the VM
    Diff {
        #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
        target: String,
    },
    /// Type text and keys into a thread's active pane
    Send {
        #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
        target: String,
        /// Text to type
        text: Option<String>,
        /// Keys to press after the text, like "enter" or "ctrl+c" (repeatable)
        #[arg(short, long = "key")]
        keys: Vec<String>,
    },
    /// Threads that roboport stopped after they were done
    Archive {
        #[command(subcommand)]
        cmd: ArchiveCmd,
    },
}

#[derive(Subcommand)]
enum ProjectCmd {
    /// Open the IDE with only the threads of one project
    #[command(alias = "a")]
    Attach {
        /// Default: the project of this folder, else the project of the last thread you looked at
        #[arg(add = ArgValueCompleter::new(complete::project_name_candidates))]
        name: Option<String>,
    },
    /// List the projects that have threads
    #[command(alias = "list")]
    Ls,
}

#[derive(Subcommand)]
enum ArchiveCmd {
    /// List the archive records
    Ls,
    /// Archive a running thread now, without a done mark
    Add {
        #[arg(add = ArgValueCompleter::new(complete::thread_candidates))]
        target: String,
    },
    /// Show one record with the last screen of the thread
    Show {
        #[arg(add = ArgValueCompleter::new(complete::archive_candidates))]
        id: u64,
    },
    /// Start an archived thread again; a Claude thread continues its conversation
    Restore {
        #[arg(add = ArgValueCompleter::new(complete::archive_candidates))]
        id: u64,
    },
    /// Forget a record
    Rm {
        #[arg(add = ArgValueCompleter::new(complete::archive_candidates))]
        id: u64,
    },
}

#[derive(Subcommand)]
enum SecretCmd {
    /// Store a secret; reads the value from stdin (no echo on a terminal)
    Set { name: String },
    /// List stored secrets (names only)
    Ls,
    /// Delete a secret
    Rm { name: String },
}

/// Reads one line from stdin; turns echo off when stdin is a terminal
fn read_secret(prompt: &str) -> Result<String> {
    let tty = std::io::stdin().is_terminal();
    let mut old: Option<libc::termios> = None;
    if tty {
        eprint!("{prompt}");
        // SAFETY: termios calls on stdin with a valid struct
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) == 0 {
                old = Some(t);
                t.c_lflag &= !libc::ECHO;
                libc::tcsetattr(0, libc::TCSANOW, &t);
            }
        }
    }
    let mut line = String::new();
    let res = std::io::stdin().read_line(&mut line);
    if let Some(t) = old {
        // SAFETY: restores the saved terminal mode
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
        eprintln!();
    }
    res?;
    let value = line.trim().to_string();
    if value.is_empty() {
        bail!("empty value");
    }
    Ok(value)
}

#[derive(Subcommand)]
enum DevvmCmd {
    /// Build the VM image now (it is built on first use too)
    Build {
        /// Build the image with the settings of `[project.NAME]`; the default is the project of the current folder
        #[arg(long, value_name = "NAME", add = ArgValueCompleter::new(complete::project_candidates))]
        project: Option<String>,
    },
}

#[derive(Subcommand)]
enum RunnerCmd {
    /// Run the runner in the foreground
    Start,
    /// Stop the runner and all its threads
    Stop,
    /// Show whether the runner is running
    Status,
    /// Pipe stdin/stdout to the runner (SSH forced command)
    Stdio {
        #[arg(long, value_enum)]
        profile: Option<ProfileArg>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ProfileArg {
    Owner,
    Remote,
}

fn exe() -> Result<PathBuf> {
    std::env::current_exe().context("find own executable")
}

async fn connect() -> Result<Connection> {
    conn::connect_local(&exe()?, "cli").await
}

/// Connect for the IDE. An old runner gets a question: stop it now and start a new one
async fn connect_ide() -> Result<Connection> {
    let e = match connect().await {
        Ok(c) => return Ok(c),
        Err(e) => e,
    };
    let Some(m) = e.downcast_ref::<conn::ProtocolMismatch>() else {
        return Err(e);
    };
    if !std::io::stdin().is_terminal() {
        return Err(e);
    }
    eprintln!("{}", m.describe());
    if !roboport_tui::confirm("Stop the old runner now?")? {
        eprintln!("Run: roboport runner stop");
        std::process::exit(1);
    }
    stop_runner().await?;
    connect().await
}

/// Stop the runner. False when none runs. A runner of another version gets SIGTERM
async fn stop_runner() -> Result<bool> {
    let Some(stream) = conn::try_connect_local().await else {
        return Ok(false);
    };
    let cred = stream.peer_cred().ok();
    let (rd, wr) = stream.into_split();
    match Connection::from_stream(rd, wr, "cli").await {
        Ok(mut c) => {
            c.send(&ClientMsg::Shutdown).await?;
            // The runner closes the connection when it stops
            let closed = async { while c.recv().await.ok().flatten().is_some() {} };
            tokio::time::timeout(STOP_WAIT, closed).await.map_err(|_| stop_timeout())?;
        }
        // A runner of another version: stop it with SIGTERM, which it handles like Shutdown
        Err(e) => {
            let pid = cred.filter(|c| c.uid() == unsafe { libc::getuid() }).and_then(|c| c.pid()).ok_or(e)?;
            // SAFETY: plain kill(2) on the PID of our own runner
            unsafe { libc::kill(pid, libc::SIGTERM) };
            let gone = async {
                while conn::try_connect_local().await.is_some() {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            };
            tokio::time::timeout(STOP_WAIT, gone).await.map_err(|_| stop_timeout())?;
        }
    }
    Ok(true)
}

/// The runner stops its VMs before it exits, which can take some seconds
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

fn stop_timeout() -> anyhow::Error {
    anyhow::anyhow!("the runner did not stop in {} s; look at the runner log", STOP_WAIT.as_secs())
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

async fn list(c: &mut Connection) -> Result<Vec<ThreadInfo>> {
    c.request(&ClientMsg::ListThreads, |m| match m {
        ServerMsg::Threads(s) => Some(s),
        _ => None,
    })
    .await
}

fn resolve(threads: &[ThreadInfo], target: &str) -> Result<ThreadId> {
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

fn age(secs: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let d = now.saturating_sub(secs);
    match d {
        0..60 => format!("{d}s"),
        60..3600 => format!("{}m", d / 60),
        3600..86400 => format!("{}h", d / 3600),
        _ => format!("{}d", d / 86400),
    }
}

fn status_word(s: &ThreadInfo) -> &'static str {
    if s.done.is_some() && s.status == AgentStatus::Idle {
        return "done";
    }
    match s.status {
        AgentStatus::Idle => "idle",
        AgentStatus::Working => "working",
        AgentStatus::Waiting => "waiting",
        AgentStatus::Question => "question",
        AgentStatus::Plan => "plan",
        AgentStatus::Permission => "permission",
        AgentStatus::Exited => "exited",
    }
}

fn own_thread() -> Option<ThreadId> {
    std::env::var("ROBOPORT_THREAD").ok()?.parse().ok()
}

/// The request for `roboport done`. With a target, the user marks the thread. With no target, an agent
/// in a thread marks its own thread, which is only a hint
fn done_message(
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

async fn run(cli: Cli) -> Result<()> {
    let config = Config::load()?;
    let cmd = match cli.cmd {
        None => {
            if !std::io::stdout().is_terminal() {
                bail!("the IDE needs a terminal");
            }
            let c = connect_ide().await?;
            let cwd = std::env::current_dir().unwrap_or_default();
            roboport_tui::run(c, Options { config, cwd, attach: None, open_composer: false, project: None }).await?;
            return Ok(());
        }
        Some(Cmd::New(a)) => ThreadCmd::New(a),
        Some(Cmd::Attach(a)) => ThreadCmd::Attach(a),
        Some(Cmd::Done(a)) => ThreadCmd::Done(a),
        Some(Cmd::Thread { cmd }) => cmd,
        Some(Cmd::Project { cmd: None }) => return project_attach(config, None).await,
        Some(Cmd::Project { cmd: Some(ProjectCmd::Attach { name }) }) => return project_attach(config, name).await,
        Some(Cmd::Project { cmd: Some(ProjectCmd::Ls) }) => return project_ls().await,
        Some(Cmd::Completions { shell }) => return complete::registration(shell, &mut std::io::stdout()),
        Some(Cmd::Secret { cmd }) => return secret(cmd),
        Some(Cmd::Devvm { cmd: DevvmCmd::Build { project } }) => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let (name, devvm) = build_settings(&config, project.as_deref(), &cwd)?;
            if let Some(n) = &name {
                eprintln!("settings of project {n}");
            }
            let disk = roboport_devvm::image::ensure_rootfs(&devvm, &|l| eprintln!("{l}")).await?;
            println!("{}", disk.display());
            return Ok(());
        }
        Some(Cmd::Runner { cmd }) => return runner(cmd).await,
    };
    thread(config, cmd).await
}

/// The project for `roboport project`: the name, else the project of the folder, else the last project
/// of the IDE if it still has threads
fn pick_project(
    threads: &[ThreadInfo],
    name: Option<&str>,
    here: Option<String>,
    last: Option<String>,
) -> Result<String> {
    let has_threads = |p: &str| threads.iter().any(|s| s.project_key() == p);
    match name {
        Some(n) if has_threads(n) || here.as_deref() == Some(n) => Ok(n.to_owned()),
        Some(n) => bail!("no project '{n}'; see roboport project ls"),
        None => {
            here.or(last.filter(|p| has_threads(p))).context("no project here; give a name, see roboport project ls")
        }
    }
}

async fn project_attach(config: Config, name: Option<String>) -> Result<()> {
    let mut c = connect_ide().await?;
    let threads = list(&mut c).await?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let here = roboport_core::project::project_name(&cwd);
    let last = roboport_core::ui_state::UiState::load().last_project;
    let project = pick_project(&threads, name.as_deref(), here, last)?;
    if !std::io::stdout().is_terminal() {
        bail!("the IDE needs a terminal");
    }
    roboport_tui::run(c, Options { config, cwd, attach: None, open_composer: false, project: Some(project) }).await?;
    Ok(())
}

/// Rows for `roboport project ls`: name, threads, waiting threads, idle time of the newest activity
fn project_rows(threads: &[ThreadInfo]) -> Vec<(String, usize, usize, u64)> {
    let mut map: std::collections::BTreeMap<&str, (usize, usize, u64)> = Default::default();
    for s in threads {
        let e = map.entry(s.project_key()).or_default();
        e.0 += 1;
        e.1 += usize::from(s.status.is_waiting());
        e.2 = e.2.max(s.last_activity);
    }
    map.into_iter().map(|(p, (n, w, t))| (p.to_owned(), n, w, t)).collect()
}

async fn project_ls() -> Result<()> {
    let Some(stream) = conn::try_connect_local().await else {
        println!("runner is not running");
        return Ok(());
    };
    let (rd, wr) = stream.into_split();
    let mut c = Connection::from_stream(rd, wr, "cli").await?;
    let rows = project_rows(&list(&mut c).await?);
    if rows.is_empty() {
        println!("no projects");
        return Ok(());
    }
    let w = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(7).max(7);
    println!("{:<w$}  {:>7}  {:>7}  {:>5}", "PROJECT", "THREADS", "WAITING", "IDLE");
    for (p, n, waiting, t) in rows {
        println!("{p:<w$}  {n:>7}  {waiting:>7}  {:>5}", age(t));
    }
    Ok(())
}

async fn thread(config: Config, cmd: ThreadCmd) -> Result<()> {
    match cmd {
        ThreadCmd::New(NewArgs { prompt, harness, shell, command, name, cwd, detach, vm, no_parent }) => {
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
        }
        ThreadCmd::Attach(AttachArgs { target }) => {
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
        }
        ThreadCmd::Ls => {
            let Some(stream) = conn::try_connect_local().await else {
                println!("runner is not running");
                return Ok(());
            };
            let (rd, wr) = stream.into_split();
            let mut c = Connection::from_stream(rd, wr, "cli").await?;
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
        }
        ThreadCmd::Saved => {
            let mut c = connect().await?;
            let (list, _) = saved_request(&mut c, &ClientMsg::ListSaved).await?;
            if list.is_empty() {
                println!("no saved threads");
            }
            for s in &list {
                println!("{:>4}  {:<24}  {:<24}  {}", s.id, s.name, s.mark(), s.cwd.display());
            }
        }
        ThreadCmd::Restore => {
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
        }
        ThreadCmd::Done(DoneArgs { target, undo, recap }) => {
            let mut c = connect().await?;
            let threads = match &target {
                Some(_) => list(&mut c).await?,
                None => Vec::new(),
            };
            let msg = done_message(&threads, target.as_deref(), own_thread(), undo, recap)?;
            c.send(&msg).await?;
            c.request(&ClientMsg::Ping, |m| matches!(m, ServerMsg::Pong).then_some(())).await?;
            println!("{}", if undo { "done mark removed" } else { "marked done" });
        }
        ThreadCmd::Archive { cmd } => {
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
        }
        ThreadCmd::Kill { target, with_helpers } => {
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
        }
        ThreadCmd::Fetch { target } => {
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
        }
        ThreadCmd::Diff { target } => {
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
        }
        ThreadCmd::Capture { target } => {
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
        }
        ThreadCmd::Send { target, text, keys } => {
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
        }
    }
    Ok(())
}

fn secret(cmd: SecretCmd) -> Result<()> {
    match cmd {
        SecretCmd::Set { name } => {
            roboport_core::secrets::check_name(&name)?;
            let value = read_secret(&format!("value for '{name}': "))?;
            if roboport_core::secrets::set(&name, &value)? {
                println!("stored '{name}' (encrypted with systemd-creds, TPM2 + host key)");
            } else {
                println!("stored '{name}' in a plain 0600 file: systemd-creds is not available");
            }
        }
        SecretCmd::Ls => {
            for (name, enc) in roboport_core::secrets::list()? {
                println!("{name}{}", if enc { "" } else { "  (plain file)" });
            }
        }
        SecretCmd::Rm { name } => {
            if !roboport_core::secrets::remove(&name)? {
                bail!("no secret '{name}'");
            }
            println!("removed '{name}'");
        }
    }
    Ok(())
}

async fn runner(cmd: RunnerCmd) -> Result<()> {
    match cmd {
        RunnerCmd::Start => unreachable!("handled before the async runtime"),
        RunnerCmd::Stop => {
            if stop_runner().await? {
                println!("runner stopped");
            } else {
                println!("runner is not running");
            }
        }
        RunnerCmd::Status => match conn::try_connect_local().await {
            Some(stream) => {
                let (rd, wr) = stream.into_split();
                let mut c = Connection::from_stream(rd, wr, "cli").await?;
                let n = list(&mut c).await?.len();
                println!("runner is running: {} threads, socket {}", n, roboport_core::paths::socket_path().display());
            }
            None => println!("runner is not running"),
        },
        RunnerCmd::Stdio { profile } => {
            let p = profile.map(|p| match p {
                ProfileArg::Owner => Profile::Owner,
                ProfileArg::Remote => Profile::Remote,
            });
            conn::stdio_bridge(&exe()?, p).await?;
        }
    }
    Ok(())
}

/// The project name and the DevVM settings for `devvm build`.
/// An explicit name must have a `[project.NAME]` table; else the name comes from the folder
fn build_settings(
    config: &Config,
    project: Option<&str>,
    cwd: &std::path::Path,
) -> Result<(Option<String>, roboport_core::config::DevVm)> {
    let name = match project {
        Some(n) if config.project.contains_key(n) => Some(n.to_owned()),
        Some(n) => bail!("no [project.{n}] table in the config"),
        None => roboport_core::project::settings_name(cwd).filter(|n| config.project.contains_key(n)),
    };
    let devvm = config.devvm_for(name.as_deref());
    Ok((name, devvm))
}

fn main() -> Result<()> {
    // Answers a shell that asks for completions (COMPLETE is set) and exits
    CompleteEnv::with_factory(Cli::command).complete();
    let cli = Cli::parse();
    if let Some(Cmd::Runner { cmd: RunnerCmd::Start }) = &cli.cmd {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
            .with_writer(std::io::stderr)
            .init();
        // The daemon builds its own runtime
        return roboport_runner::daemon::run(Config::load()?);
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(run(cli))
}

/// Text for `roboport thread diff`. Color and the hint only when `tty`. The runner cleaned the text;
/// escape characters are removed again here, so a bug in the runner cannot reach the terminal
fn render_archive(list: &[ArchiveInfo]) -> String {
    if list.is_empty() {
        return "no archived threads\n".into();
    }
    let name_w = list.iter().map(|a| a.name.chars().count()).max().unwrap_or(4).clamp(4, 40);
    let mut out = format!("{:>4}  {:<name_w$}  {:<32} {:>5}  FOLDER\n", "ID", "NAME", "MARK", "AGE");
    for a in list {
        let name: String = a.name.chars().take(name_w).collect();
        out +=
            &format!("{:>4}  {name:<name_w$}  {:<32} {:>5}  {}\n", a.id, a.mark(), age(a.archived_at), a.cwd.display());
    }
    out
}

fn render_archive_record(a: &ArchiveInfo) -> String {
    let mut out = format!("{} (record {})\nmark: {}\nfolder: {}\n", a.name, a.id, a.mark(), a.cwd.display());
    if let Some(b) = &a.branch {
        out += &format!("branch: {b}\n");
    }
    if let Some(r) = &a.done_recap {
        out += &format!("recap: {r}\n");
    }
    out += "last screen:\n";
    for l in &a.last_screen {
        out += &format!("  {l}\n");
    }
    out
}

fn render_review(r: &Review, tty: bool, target: &str) -> String {
    use roboport_proto::text::{DiffLine, clean_text, diff_line_kind};
    let paint = |code: &str, line: &str| if tty { format!("\x1b[{code}m{line}\x1b[0m") } else { line.to_string() };
    let unfetched = r.unfetched.map_or("?".to_string(), |n| n.to_string());
    let mut out =
        format!("{}  {}..{}  {} commits, {unfetched} not fetched\n", paint("1", &r.branch), r.base, r.tip, r.commits);
    if r.dirty > 0 {
        out += &format!("{} files in the VM have changes that are not committed; fetch does not copy them\n", r.dirty);
    }
    if r.rewritten {
        out += "history was rewritten: the base commit is not in the history of the branch\n";
    }
    if r.removed > 0 {
        out += &format!("{} control or hidden characters were removed from the text\n", r.removed);
    }
    out += "\n";
    let stat = clean_text(r.stat.as_bytes()).text;
    if !stat.is_empty() {
        out += &stat;
        out += "\n";
    }
    let diff = clean_text(r.diff.as_bytes()).text;
    for line in diff.lines() {
        let code = match diff_line_kind(line) {
            DiffLine::Header => "1",
            DiffLine::Hunk => "36",
            DiffLine::Add => "32",
            DiffLine::Del => "31",
            DiffLine::Context => "",
        };
        out += &if code.is_empty() { line.to_string() } else { paint(code, line) };
        out += "\n";
    }
    if r.truncated {
        out += &format!("[diff cut at {} KiB; run git diff in your repo after the fetch to see all]\n", 512);
    }
    if tty {
        out += &format!("\nTo copy the branch into your repo: roboport thread fetch {target:?}\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Review {
        Review {
            branch: "roboport/x-1-abcd".into(),
            base: "aaaa".into(),
            tip: "bbbb".into(),
            commits: 2,
            unfetched: None,
            dirty: 1,
            stat: " a | 1 +\n".into(),
            diff: "diff --git a/a b/a\n+new\n-old\n\x1b[2J+evil\n".into(),
            truncated: true,
            removed: 3,
            rewritten: false,
        }
    }

    #[test]
    fn diff_to_a_pipe_is_plain() {
        let out = render_review(&sample(), false, "x");
        assert!(!out.contains('\x1b') && !out.contains("roboport thread fetch"), "{out}");
        assert!(out.contains("2 commits, ? not fetched") && out.contains("+evil") && out.contains("[diff cut"));
    }

    #[test]
    fn diff_to_a_terminal_has_color_and_a_hint() {
        let out = render_review(&sample(), true, "x");
        assert!(out.contains("\x1b[32m+new") && out.contains("\x1b[31m-old"));
        assert!(out.contains("roboport thread fetch"));
        // The escape from the text is gone; the only escapes are our own color codes
        assert!(!out.contains("\x1b[2J"));
    }

    fn info(id: u64, name: &str) -> ThreadInfo {
        ThreadInfo { id, name: name.into(), ..Default::default() }
    }

    fn record(id: u64, name: &str) -> ArchiveInfo {
        ArchiveInfo {
            id,
            name: name.into(),
            cwd: "/work/api".into(),
            harness: Some("claude".into()),
            devvm: false,
            branch: None,
            archived_at: 0,
            conversation: true,
            resumes: true,
            done_recap: Some("tests pass".into()),
            last_screen: vec!["$ ls".into(), "a b".into()],
        }
    }

    #[test]
    fn archive_list_and_record_render() {
        assert_eq!(render_archive(&[]), "no archived threads\n");
        let out = render_archive(&[record(3, "api")]);
        assert!(out.contains("resumes conversation") && out.contains("/work/api") && out.lines().count() == 2, "{out}");
        let one = render_archive_record(&record(3, "api"));
        assert!(one.contains("recap: tests pass") && one.contains("  $ ls\n  a b\n"), "{one}");
    }

    #[test]
    fn done_with_a_target_is_a_user_mark() {
        let list = [info(1, "api"), info(2, "web")];
        let m = done_message(&list, Some("web"), Some(1), false, None).unwrap();
        assert_eq!(m, ClientMsg::MarkDone { thread: 2, done: true, hint: false, recap: None });
        let m = done_message(&list, Some("2"), None, true, None).unwrap();
        assert_eq!(m, ClientMsg::MarkDone { thread: 2, done: false, hint: false, recap: None });
        assert!(done_message(&list, Some("nope"), None, false, None).is_err());
    }

    #[test]
    fn done_with_no_target_is_a_hint_of_the_own_thread() {
        let m = done_message(&[], None, Some(7), false, Some("tests pass".into())).unwrap();
        assert_eq!(m, ClientMsg::MarkDone { thread: 7, done: true, hint: true, recap: Some("tests pass".into()) });
        let e = done_message(&[], None, None, false, None).unwrap_err().to_string();
        assert!(e.contains("inside a roboport thread"), "{e}");
    }

    #[test]
    fn done_shows_as_a_status_only_when_idle() {
        let mut s = info(1, "a");
        assert_eq!(status_word(&s), "idle");
        s.done = Some(DoneBy::User);
        assert_eq!(status_word(&s), "done");
        s.status = AgentStatus::Working;
        assert_eq!(status_word(&s), "working");
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("roboport").chain(args.iter().copied()))
    }

    #[test]
    fn thread_commands_live_in_the_thread_group() {
        for args in [&["thread", "ls"][..], &["t", "list"], &["t", "kill", "api"], &["t", "archive", "ls"]] {
            assert!(matches!(parse(args), Ok(Cli { cmd: Some(Cmd::Thread { .. }) })), "{args:?}");
        }
        assert!(matches!(parse(&["t", "a", "api"]), Ok(Cli { cmd: Some(Cmd::Thread { cmd: ThreadCmd::Attach(_) }) })));
        for old in ["ls", "kill", "capture", "send", "fetch", "diff", "saved", "restore", "archive"] {
            assert!(parse(&[old]).is_err(), "{old} is still a top-level command");
        }
    }

    #[test]
    fn new_attach_and_done_are_top_level_shortcuts() {
        assert!(matches!(parse(&["new", "-d", "fix it"]), Ok(Cli { cmd: Some(Cmd::New(_)) })));
        assert!(matches!(parse(&["a", "api"]), Ok(Cli { cmd: Some(Cmd::Attach(_)) })));
        let Ok(Cli { cmd: Some(Cmd::Done(d)) }) = parse(&["done", "--recap", "tests pass"]) else { panic!() };
        assert_eq!(d.recap.as_deref(), Some("tests pass"));
    }

    fn in_project(id: u64, project: Option<&str>, last_activity: u64) -> ThreadInfo {
        ThreadInfo { project: project.map(Into::into), last_activity, ..info(id, "t") }
    }

    #[test]
    fn project_comes_from_the_name_the_folder_or_the_last_view() {
        let list = [in_project(1, Some("web"), 0), in_project(2, None, 0)];
        let pick = |n: Option<&str>, here: Option<&str>, last: Option<&str>| {
            pick_project(&list, n, here.map(Into::into), last.map(Into::into))
        };
        assert_eq!(pick(Some("web"), None, None).unwrap(), "web");
        assert_eq!(pick(Some("~"), None, None).unwrap(), "~");
        // A folder project with no threads yet is fine: the view can start the first thread
        assert_eq!(pick(Some("api"), Some("api"), None).unwrap(), "api");
        assert!(pick(Some("api"), None, None).unwrap_err().to_string().contains("roboport project ls"));
        assert_eq!(pick(None, Some("api"), Some("web")).unwrap(), "api");
        assert_eq!(pick(None, None, Some("web")).unwrap(), "web");
        // A last project with no threads left gives the error
        let e = pick(None, None, Some("gone")).unwrap_err().to_string();
        assert!(e.contains("no project here"), "{e}");
    }

    #[test]
    fn project_rows_count_threads_by_project() {
        let mut w = in_project(2, Some("web"), 50);
        w.status = AgentStatus::Question;
        let rows = project_rows(&[in_project(1, Some("web"), 10), w, in_project(3, None, 5)]);
        assert_eq!(rows, [("web".to_string(), 2, 1, 50), ("~".to_string(), 1, 0, 5)]);
    }

    #[test]
    fn project_command_and_aliases() {
        assert!(matches!(parse(&["project"]), Ok(Cli { cmd: Some(Cmd::Project { cmd: None }) })));
        assert!(matches!(parse(&["p"]), Ok(Cli { cmd: Some(Cmd::Project { cmd: None }) })));
        assert!(matches!(parse(&["p", "ls"]), Ok(Cli { cmd: Some(Cmd::Project { cmd: Some(ProjectCmd::Ls) }) })));
        let Ok(Cli { cmd: Some(Cmd::Project { cmd: Some(ProjectCmd::Attach { name }) }) }) = parse(&["p", "a", "web"])
        else {
            panic!()
        };
        assert_eq!(name.as_deref(), Some("web"));
    }

    const CONFIG: &str = "[devvm]\ncpus = 2\n[project.web]\ncpus = 6\nsetup = \"apt-get install -y make\"\n";

    #[test]
    fn build_uses_the_named_project() {
        let c = Config::parse(CONFIG).unwrap();
        let (name, d) = build_settings(&c, Some("web"), std::path::Path::new("/")).unwrap();
        assert_eq!(name.as_deref(), Some("web"));
        assert_eq!(d.cpus, 6);
        assert_eq!(d.setup, "apt-get install -y make");
    }

    #[test]
    fn build_rejects_an_unknown_project() {
        let c = Config::parse(CONFIG).unwrap();
        assert!(build_settings(&c, Some("nope"), std::path::Path::new("/")).is_err());
    }

    #[test]
    fn build_uses_the_project_of_the_folder() {
        let c = Config::parse(CONFIG).unwrap();
        let root = std::env::temp_dir().join(format!("roboport-cli-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("web/.git")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        let (name, d) = build_settings(&c, None, &root.join("web")).unwrap();
        assert_eq!((name.as_deref(), d.cpus), (Some("web"), 6));
        let (name, d) = build_settings(&c, None, &root.join("other")).unwrap();
        assert_eq!((name, d), (None, c.devvm.clone()));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
