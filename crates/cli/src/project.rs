//! The `roboport project` commands

use std::io::IsTerminal;

use anyhow::{Context, Result, bail};
use roboport_core::config::Config;
use roboport_proto::ThreadInfo;
use roboport_tui::Options;

use crate::thread::list;
use crate::{age, connect_ide, connect_running};

/// The project for `roboport project`: the name, else the project of the folder, else the last project
/// of the IDE if it still has threads
pub(crate) fn pick_project(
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

pub(crate) async fn project_attach(config: Config, name: Option<String>) -> Result<()> {
    // Before the connect, which can start a runner or ask about an old one
    if !std::io::stdout().is_terminal() {
        bail!("the IDE needs a terminal");
    }
    let mut c = connect_ide().await?;
    let threads = list(&mut c).await?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let here = roboport_core::project::project_name(&cwd);
    let last = roboport_core::ui_state::UiState::load().last_project;
    let project = pick_project(&threads, name.as_deref(), here, last)?;
    roboport_tui::run(c, Options { config, cwd, attach: None, open_composer: false, project: Some(project) }).await?;
    Ok(())
}

/// Rows for `roboport project ls`: name, threads, waiting threads, idle time of the newest activity
pub(crate) fn project_rows(threads: &[ThreadInfo]) -> Vec<(String, usize, usize, u64)> {
    let mut map: std::collections::BTreeMap<&str, (usize, usize, u64)> = Default::default();
    for s in threads {
        let e = map.entry(s.project_key()).or_default();
        e.0 += 1;
        e.1 += usize::from(s.status.is_waiting());
        e.2 = e.2.max(s.last_activity);
    }
    map.into_iter().map(|(p, (n, w, t))| (p.to_owned(), n, w, t)).collect()
}

pub(crate) async fn project_ls() -> Result<()> {
    let Some(c) = connect_running("cli").await else {
        println!("runner is not running");
        return Ok(());
    };
    let mut c = c?;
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
