//! Runner and client over an in-memory pipe

use std::collections::HashMap;
use std::time::Duration;

use roboport_core::config::Config;
use roboport_proto::*;

use crate::conn::Connection;
use crate::state::{Runner, View};

async fn connect(runner: &std::sync::Arc<Runner>, profile: Profile) -> Connection {
    let (client, server) = tokio::io::duplex(1 << 20);
    let (srd, swr) = tokio::io::split(server);
    tokio::spawn(crate::server::serve(runner.clone(), srd, swr, profile));
    let (crd, cwr) = tokio::io::split(client);
    Connection::from_stream(crd, cwr, "test").await.unwrap()
}

fn argv(cmd: &str) -> CommandSpec {
    CommandSpec::Argv(vec!["sh".into(), "-c".into(), cmd.into()])
}

fn create(cmd: &str, isolation: Isolation) -> ClientMsg {
    ClientMsg::CreateThread(CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv(cmd),
        isolation,
        size: Size::new(40, 10),
        parent: None,
    })
}

/// Collect screen text of a pane until `pred` matches or time runs out
async fn screen_until(conn: &mut Connection, pred: impl Fn(&[String]) -> bool) -> Vec<String> {
    let mut screen = vec![String::new(); 50];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let msg = tokio::time::timeout_at(deadline, conn.recv()).await;
        let Ok(Ok(Some(msg))) = msg else {
            return screen;
        };
        if let ServerMsg::PaneUpdate(u) = msg {
            for (row, cells) in u.lines {
                screen[row as usize] = cells.iter().map(|c| c.ch).collect::<String>().trim_end().into();
            }
            if pred(&screen) {
                return screen;
            }
        }
    }
}

#[tokio::test]
async fn create_attach_type_and_see_output() {
    let runner = Runner::new(Config::default());
    let mut c = connect(&runner, Profile::Owner).await;
    let id = c
        .request(&create("read x; echo got:$x; sleep 5", Isolation::Naked), |m| match m {
            ServerMsg::Created(id) => Some(id),
            _ => None,
        })
        .await
        .unwrap();
    c.send(&ClientMsg::Attach { thread: id, viewport: Size::new(30, 8) }).await.unwrap();
    let info = runner.list(Profile::Owner).into_iter().find(|s| s.id == id).unwrap();
    let pane = info.tabs[0].active_pane;
    for ch in "hi".chars() {
        let ev = InputEvent::Key(KeyEvent::new(KeyCode::Char(ch), 0));
        c.send(&ClientMsg::Input { pane, event: ev }).await.unwrap();
    }
    let ev = InputEvent::Key(KeyEvent::new(KeyCode::Enter, 0));
    c.send(&ClientMsg::Input { pane, event: ev }).await.unwrap();
    let screen = screen_until(&mut c, |s| s.iter().any(|l| l == "got:hi")).await;
    assert!(screen.iter().any(|l| l == "got:hi"), "screen: {screen:?}");
    runner.shutdown();
}

#[tokio::test]
async fn pane_is_resized_to_viewport() {
    let runner = Runner::new(Config::default());
    let mut c = connect(&runner, Profile::Owner).await;
    let id = c
        .request(&create("sleep 0.3; stty size; sleep 5", Isolation::Naked), |m| match m {
            ServerMsg::Created(id) => Some(id),
            _ => None,
        })
        .await
        .unwrap();
    c.send(&ClientMsg::Attach { thread: id, viewport: Size::new(33, 7) }).await.unwrap();
    let screen = screen_until(&mut c, |s| s.iter().any(|l| l == "7 33")).await;
    assert!(screen.iter().any(|l| l == "7 33"), "screen: {screen:?}");
    runner.shutdown();
}

#[tokio::test]
async fn remote_profile_cannot_go_naked_or_see_naked() {
    let runner = Runner::new(Config::default());
    let mut owner = connect(&runner, Profile::Owner).await;
    owner
        .request(&create("sleep 5", Isolation::Naked), |m| matches!(m, ServerMsg::Created(_)).then_some(()))
        .await
        .unwrap();
    let mut remote = connect(&runner, Profile::Remote).await;
    let err = remote
        .request(&create("true", Isolation::Naked), |m| matches!(m, ServerMsg::Created(_)).then_some(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("naked"), "{err}");
    let list = remote
        .request(&ClientMsg::ListThreads, |m| match m {
            ServerMsg::Threads(s) => Some(s),
            _ => None,
        })
        .await
        .unwrap();
    assert!(list.is_empty());
    runner.shutdown();
}

#[tokio::test]
async fn profile_can_only_be_lowered() {
    let runner = Runner::new(Config::default());
    let (client, server) = tokio::io::duplex(1 << 16);
    let (srd, swr) = tokio::io::split(server);
    tokio::spawn(crate::server::serve(runner.clone(), srd, swr, Profile::Remote));
    let (crd, mut cwr) = tokio::io::split(client);
    use tokio::io::AsyncWriteExt;
    cwr.write_all(&encode(&ClientMsg::DeclareProfile(Profile::Owner))).await.unwrap();
    let c = Connection::from_stream(crd, cwr, "test").await.unwrap();
    assert_eq!(c.profile, Profile::Remote);
}

#[tokio::test]
async fn shell_thread_ends_when_command_exits() {
    let runner = Runner::new(Config {
        runner: roboport_core::config::Runner { keep_exited: false, ..Default::default() },
        ..Config::default()
    });
    let mut c = connect(&runner, Profile::Owner).await;
    c.send(&ClientMsg::Subscribe).await.unwrap();
    let id = c
        .request(&create("exit 3", Isolation::Naked), |m| match m {
            ServerMsg::Created(id) => Some(id),
            _ => None,
        })
        .await
        .unwrap();
    let removed = tokio::time::timeout(
        Duration::from_secs(5),
        c.request(&ClientMsg::Ping, |m| matches!(m, ServerMsg::ThreadRemoved(x) if x == id).then_some(())),
    )
    .await;
    assert!(removed.is_ok());
}

#[tokio::test]
async fn remote_profile_cannot_answer_approvals() {
    let runner = Runner::new(Config::default());
    let mut remote = connect(&runner, Profile::Remote).await;
    let err = remote
        .request(&ClientMsg::Approve { id: 1, allow: true }, |m| matches!(m, ServerMsg::Pong).then_some(()))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("owner"), "{err}");
    let mut owner = connect(&runner, Profile::Owner).await;
    owner.send(&ClientMsg::Approve { id: 1, allow: true }).await.unwrap();
    owner.request(&ClientMsg::Ping, |m| matches!(m, ServerMsg::Pong).then_some(())).await.unwrap();
    runner.shutdown();
}

#[tokio::test]
async fn closing_an_earlier_tab_keeps_the_active_tab() {
    let runner = Runner::new(Config::default());
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv("sleep 5"),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    let id = runner.create_thread(Profile::Owner, req).unwrap();
    for _ in 0..3 {
        runner.new_tab(Profile::Owner, id, Some(argv("sleep 5"))).unwrap();
    }
    runner.select_tab(Profile::Owner, id, 2).unwrap();
    let info = runner.thread_info(Profile::Owner, id).unwrap();
    let active = info.tabs[2].id;
    runner.close_pane(Profile::Owner, info.tabs[0].active_pane).unwrap();
    let info = runner.thread_info(Profile::Owner, id).unwrap();
    assert_eq!(info.tabs[info.active_tab].id, active);
    runner.shutdown();
}

#[tokio::test]
async fn move_tab_reorders_and_keeps_the_active_tab() {
    let runner = Runner::new(Config::default());
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv("sleep 5"),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    let id = runner.create_thread(Profile::Owner, req).unwrap();
    for _ in 0..3 {
        runner.new_tab(Profile::Owner, id, Some(argv("sleep 5"))).unwrap();
    }
    let ids = |r: &Runner| -> Vec<_> { r.thread_info(Profile::Owner, id).unwrap().tabs.iter().map(|t| t.id).collect() };
    let before = ids(&runner);
    // The active tab is between the two ends of the move
    runner.select_tab(Profile::Owner, id, 1).unwrap();
    runner.move_tab(Profile::Owner, id, 0, 2).unwrap();
    let info = runner.thread_info(Profile::Owner, id).unwrap();
    assert_eq!(ids(&runner), vec![before[1], before[2], before[0], before[3]]);
    assert_eq!(info.tabs[info.active_tab].id, before[1]);
    // The active tab is the moved tab
    runner.select_tab(Profile::Owner, id, 2).unwrap();
    runner.move_tab(Profile::Owner, id, 2, 0).unwrap();
    let info = runner.thread_info(Profile::Owner, id).unwrap();
    assert_eq!(ids(&runner), before);
    assert_eq!(info.active_tab, 0);
    assert_eq!(info.tabs[0].id, before[0]);
    // The active tab is outside the move
    runner.select_tab(Profile::Owner, id, 3).unwrap();
    runner.move_tab(Profile::Owner, id, 0, 2).unwrap();
    let info = runner.thread_info(Profile::Owner, id).unwrap();
    assert_eq!(info.tabs[info.active_tab].id, before[3]);
    // The moved tab was before the active tab and goes after it
    runner.select_tab(Profile::Owner, id, 0).unwrap();
    let active = runner.thread_info(Profile::Owner, id).unwrap().tabs[0].id;
    runner.move_tab(Profile::Owner, id, 3, 0).unwrap();
    let info = runner.thread_info(Profile::Owner, id).unwrap();
    assert_eq!(info.tabs[info.active_tab].id, active);
    runner.shutdown();
}

#[tokio::test]
async fn swap_tabs_swaps_two_tabs_and_keeps_the_active_tab() {
    let runner = Runner::new(Config::default());
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv("sleep 5"),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    let id = runner.create_thread(Profile::Owner, req).unwrap();
    for _ in 0..3 {
        runner.new_tab(Profile::Owner, id, Some(argv("sleep 5"))).unwrap();
    }
    let ids = |r: &Runner| -> Vec<_> { r.thread_info(Profile::Owner, id).unwrap().tabs.iter().map(|t| t.id).collect() };
    let before = ids(&runner);
    for (active, a, b) in [(0, 0, 2), (2, 0, 2), (1, 0, 2)] {
        runner.select_tab(Profile::Owner, id, active).unwrap();
        let want = ids(&runner)[active];
        runner.swap_tabs(Profile::Owner, id, a, b).unwrap();
        let info = runner.thread_info(Profile::Owner, id).unwrap();
        assert_eq!(info.tabs[info.active_tab].id, want);
        runner.swap_tabs(Profile::Owner, id, a, b).unwrap();
    }
    runner.swap_tabs(Profile::Owner, id, 1, 3).unwrap();
    assert_eq!(ids(&runner), vec![before[0], before[3], before[2], before[1]]);
    // Bad indexes change nothing
    runner.swap_tabs(Profile::Owner, id, 1, 1).unwrap();
    runner.swap_tabs(Profile::Owner, id, 1, 9).unwrap();
    assert_eq!(ids(&runner), vec![before[0], before[3], before[2], before[1]]);
    runner.shutdown();
}

#[tokio::test]
async fn move_tab_ignores_bad_indexes() {
    let runner = Runner::new(Config::default());
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv("sleep 5"),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    let id = runner.create_thread(Profile::Owner, req).unwrap();
    runner.new_tab(Profile::Owner, id, Some(argv("sleep 5"))).unwrap();
    let before: Vec<_> = runner.thread_info(Profile::Owner, id).unwrap().tabs.iter().map(|t| t.id).collect();
    runner.move_tab(Profile::Owner, id, 0, 5).unwrap();
    runner.move_tab(Profile::Owner, id, 5, 0).unwrap();
    runner.move_tab(Profile::Owner, id, 1, 1).unwrap();
    let after: Vec<_> = runner.thread_info(Profile::Owner, id).unwrap().tabs.iter().map(|t| t.id).collect();
    assert_eq!(before, after);
    runner.shutdown();
}

#[tokio::test]
async fn zoom_resizes_the_pane_and_restores_it() {
    let runner = Runner::new(Config::default());
    let mut c = connect(&runner, Profile::Owner).await;
    let script = "trap 'stty size' WINCH; sleep 0.3; stty size; while :; do sleep 0.05; done";
    let id = c
        .request(&create(script, Isolation::Naked), |m| match m {
            ServerMsg::Created(id) => Some(id),
            _ => None,
        })
        .await
        .unwrap();
    let pane = runner.thread_info(Profile::Owner, id).unwrap().tabs[0].active_pane;
    runner.split(Profile::Owner, pane, SplitDir::Horizontal, Some(argv("sleep 5"))).unwrap();
    // The split makes the new pane active, so focus the first pane again
    runner.focus_pane(Profile::Owner, pane).unwrap();
    c.send(&ClientMsg::Attach { thread: id, viewport: Size::new(41, 8) }).await.unwrap();
    let sizes = |s: &[String]| s.iter().filter(|l| l.starts_with("8 ")).cloned().collect::<Vec<_>>();
    let screen = screen_until(&mut c, |s| sizes(s) == ["8 20"]).await;
    assert_eq!(sizes(&screen), ["8 20"], "screen: {screen:?}");

    c.send(&ClientMsg::ToggleZoom(pane)).await.unwrap();
    let screen = screen_until(&mut c, |s| sizes(s).last().is_some_and(|l| l == "8 41")).await;
    assert_eq!(sizes(&screen).last().map(String::as_str), Some("8 41"), "screen: {screen:?}");
    let tab = &runner.thread_info(Profile::Owner, id).unwrap().tabs[0];
    assert_eq!(tab.zoomed, Some(pane));

    c.send(&ClientMsg::ToggleZoom(pane)).await.unwrap();
    let screen = screen_until(&mut c, |s| sizes(s).last().is_some_and(|l| l == "8 20") && sizes(s).len() == 3).await;
    assert_eq!(sizes(&screen).last().map(String::as_str), Some("8 20"), "screen: {screen:?}");
    assert_eq!(runner.thread_info(Profile::Owner, id).unwrap().tabs[0].zoomed, None);
    runner.shutdown();
}

#[tokio::test]
async fn resize_pane_moves_the_split_line() {
    let runner = Runner::new(Config::default());
    let mut c = connect(&runner, Profile::Owner).await;
    let script = "trap 'stty size' WINCH; sleep 0.3; stty size; while :; do sleep 0.05; done";
    let id = c
        .request(&create(script, Isolation::Naked), |m| match m {
            ServerMsg::Created(id) => Some(id),
            _ => None,
        })
        .await
        .unwrap();
    let pane = runner.thread_info(Profile::Owner, id).unwrap().tabs[0].active_pane;
    runner.split(Profile::Owner, pane, SplitDir::Horizontal, Some(argv("sleep 5"))).unwrap();
    c.send(&ClientMsg::Attach { thread: id, viewport: Size::new(41, 8) }).await.unwrap();
    let sizes = |s: &[String]| s.iter().filter(|l| l.starts_with("8 ")).cloned().collect::<Vec<_>>();
    let screen = screen_until(&mut c, |s| sizes(s) == ["8 20"]).await;
    assert_eq!(sizes(&screen), ["8 20"], "screen: {screen:?}");

    c.send(&ClientMsg::ResizePane { pane, dir: SplitDir::Horizontal, cells: 3 }).await.unwrap();
    let screen = screen_until(&mut c, |s| sizes(s).last().is_some_and(|l| l == "8 23")).await;
    assert_eq!(sizes(&screen).last().map(String::as_str), Some("8 23"), "screen: {screen:?}");

    // The split line moves back by the 2 panes next to it
    let panes = roboport_core::layout::panes(&runner.thread_info(Profile::Owner, id).unwrap().tabs[0].layout);
    c.send(&ClientMsg::ResizeSplit { first: panes[0], second: panes[1], cells: -3 }).await.unwrap();
    let screen = screen_until(&mut c, |s| sizes(s).last().is_some_and(|l| l == "8 20")).await;
    assert_eq!(sizes(&screen).last().map(String::as_str), Some("8 20"), "screen: {screen:?}");
    // There is no vertical split line
    let err = runner.resize_pane(Profile::Owner, pane, SplitDir::Vertical, 1).unwrap_err();
    assert!(err.to_string().contains("no split line"), "{err}");
    runner.shutdown();
}

#[tokio::test]
async fn runner_tells_an_old_client_what_it_uses() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let runner = Runner::new(Config::default());
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv("sleep 5"),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    runner.create_thread(Profile::Owner, req).unwrap();
    let (mut client, server) = tokio::io::duplex(1 << 16);
    let (srd, swr) = tokio::io::split(server);
    tokio::spawn(crate::server::serve(runner.clone(), srd, swr, Profile::Owner));
    client.write_all(&encode(&ClientMsg::Hello { version: 3, client: "old".into() })).await.unwrap();
    let mut dec = FrameDecoder::new();
    let mut buf = [0u8; 4096];
    let mut got = Vec::new();
    while got.len() < 2 {
        let n = client.read(&mut buf).await.unwrap();
        assert!(n > 0);
        dec.push(&buf[..n]);
        while let Some(m) = dec.next_msg::<ServerMsg>().unwrap() {
            got.push(m);
        }
    }
    match &got[0] {
        ServerMsg::Hello { version, threads, .. } => assert_eq!((*version, *threads), (PROTOCOL_VERSION, 1)),
        other => panic!("first message: {other:?}"),
    }
    assert!(matches!(&got[1], ServerMsg::Error(e) if e.starts_with("protocol version 3")));
    runner.shutdown();
}

/// Connect to a fake runner that answers Hello with `reply` bytes
async fn mismatch_from(reply: Vec<u8>) -> crate::conn::ProtocolMismatch {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (client, mut server) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut buf = [0u8; 256];
        let _ = server.read(&mut buf).await;
        let _ = server.write_all(&reply).await;
        // Keep the pipe open until the client is done
        let _ = server.read(&mut buf).await;
    });
    let (crd, cwr) = tokio::io::split(client);
    let err = Connection::from_stream(crd, cwr, "test").await.err().expect("connection must fail");
    err.downcast_ref::<crate::conn::ProtocolMismatch>().expect("typed error").clone()
}

#[tokio::test]
async fn client_reports_a_runner_with_another_protocol() {
    let hello = ServerMsg::Hello { version: 3, runner_version: "0.0.9".into(), profile: Profile::Owner, threads: 2 };
    let m = mismatch_from(encode(&hello)).await;
    assert_eq!(m.runner_protocol, Some(3));
    assert_eq!(m.threads, Some(2));
    let text = m.to_string();
    assert!(text.contains("protocol 3, roboport 0.0.9"), "{text}");
    assert!(text.contains("ends 2 threads"), "{text}");
    assert!(text.ends_with("Run: roboport runner stop"), "{text}");
}

#[tokio::test]
async fn client_reports_a_runner_too_old_to_answer() {
    // A frame that is not a ServerMsg
    let mut frame = 3u32.to_le_bytes().to_vec();
    frame.extend([250, 250, 250]);
    let m = mismatch_from(frame).await;
    assert_eq!(m, crate::conn::ProtocolMismatch { runner_protocol: None, runner_version: None, threads: None });
    assert!(m.to_string().contains("ends all its threads"));
}

/// A stream that fails on each read
struct BrokenRead;

impl tokio::io::AsyncRead for BrokenRead {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Err(std::io::ErrorKind::ConnectionReset.into()))
    }
}

#[tokio::test]
async fn read_error_is_not_a_protocol_mismatch() {
    let err = Connection::from_stream(BrokenRead, tokio::io::sink(), "test").await.err().expect("connection must fail");
    assert!(err.downcast_ref::<crate::conn::ProtocolMismatch>().is_none(), "{err:#}");
    assert!(format!("{err:#}").contains("cannot read the answer of the runner"), "{err:#}");
}

#[tokio::test]
async fn error_as_first_answer_is_a_refusal() {
    let (client, mut server) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = [0u8; 256];
        let _ = server.read(&mut buf).await;
        let _ = server.write_all(&encode(&ServerMsg::Error("busy".into()))).await;
        let _ = server.read(&mut buf).await;
    });
    let (crd, cwr) = tokio::io::split(client);
    let err = Connection::from_stream(crd, cwr, "test").await.err().expect("connection must fail");
    assert!(err.downcast_ref::<crate::conn::ProtocolMismatch>().is_none());
    assert!(err.to_string().contains("refused the connection: busy"), "{err}");
}

fn plain_thread(runner: &std::sync::Arc<Runner>) -> ThreadId {
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv("sleep 5"),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    runner.create_thread(Profile::Owner, req).unwrap()
}

fn ids(runner: &std::sync::Arc<Runner>) -> Vec<ThreadId> {
    runner.list(Profile::Owner).into_iter().map(|s| s.id).collect()
}

#[tokio::test]
async fn kill_without_helpers_keeps_them() {
    let runner = Runner::new(Config::default());
    let parent = plain_thread(&runner);
    let child = runner.create_helper_for_test(parent, "sleep 5").unwrap();
    let grandchild = runner.create_helper_for_test(child, "sleep 5").unwrap();
    let other = plain_thread(&runner);
    runner.kill_thread(Profile::Owner, parent, false).unwrap();
    let left = ids(&runner);
    assert!(!left.contains(&parent));
    assert!(left.contains(&child) && left.contains(&grandchild) && left.contains(&other));
    runner.shutdown();
}

#[tokio::test]
async fn kill_with_helpers_kills_all_descendants() {
    let runner = Runner::new(Config::default());
    let parent = plain_thread(&runner);
    let child = runner.create_helper_for_test(parent, "sleep 5").unwrap();
    let grandchild = runner.create_helper_for_test(child, "sleep 5").unwrap();
    let other = plain_thread(&runner);
    runner.kill_thread(Profile::Owner, parent, true).unwrap();
    assert_eq!(ids(&runner), [other]);
    assert!(runner.thread_info(Profile::Owner, grandchild).is_none());
    runner.shutdown();
}

fn child_of(parent: Option<ThreadId>) -> ClientMsg {
    ClientMsg::CreateThread(CreateThread { parent, ..thread_req("child", argv("sleep 5")) })
}

async fn created(c: &mut Connection, msg: &ClientMsg) -> anyhow::Result<ThreadId> {
    c.request(msg, |m| match m {
        ServerMsg::Created(id) => Some(id),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn new_thread_from_a_pane_goes_under_its_thread() {
    let runner = Runner::new(Config::default());
    let mut c = connect(&runner, Profile::Owner).await;
    let parent = plain_thread(&runner);
    let child = created(&mut c, &child_of(Some(parent))).await.unwrap();
    let grandchild = created(&mut c, &child_of(Some(child))).await.unwrap();
    let info = |id| runner.thread_info(Profile::Owner, id).unwrap();
    assert_eq!(info(child).parent, Some(parent));
    assert_eq!(info(grandchild).parent, Some(child));
    assert_eq!(info(parent).parent, None);
    // A kill with helpers also kills the threads below in the tree
    let other = plain_thread(&runner);
    runner.kill_thread(Profile::Owner, parent, true).unwrap();
    assert_eq!(ids(&runner), [other]);
    runner.shutdown();
}

#[tokio::test]
async fn a_parent_that_does_not_exist_is_dropped() {
    let runner = Runner::new(Config::default());
    let mut c = connect(&runner, Profile::Owner).await;
    let id = created(&mut c, &child_of(Some(999))).await.unwrap();
    assert_eq!(runner.thread_info(Profile::Owner, id).unwrap().parent, None);
    runner.shutdown();
}

#[tokio::test]
async fn only_the_owner_can_set_a_parent() {
    let runner = Runner::new(Config::default());
    let parent = plain_thread(&runner);
    // Remote can only start DevVM threads, and tests have no VM: check the rule itself
    assert_eq!(runner.tree_parent(Profile::Remote, Some(parent)), None);
    assert_eq!(runner.tree_parent(Profile::Owner, Some(parent)), Some(parent));
    runner.shutdown();
}

#[tokio::test]
async fn a_tree_child_is_no_helper_for_the_archive() {
    let dir = TmpDir::new("tree-archive");
    let r = Runner::with_store(Config::default(), dir.0.clone());
    let parent = r.create_thread(Profile::Owner, thread_req("alpha", CommandSpec::Shell)).unwrap();
    let tree = |r: &std::sync::Arc<Runner>, name| {
        r.create_thread(Profile::Owner, CreateThread { parent: Some(parent), ..thread_req(name, CommandSpec::Shell) })
            .unwrap()
    };
    // The parent and a child with a live parent can both be archived
    let child = tree(&r, "beta");
    r.archive_by_user(Profile::Owner, child).await.unwrap();
    let orphan = tree(&r, "gamma");
    r.kill_thread(Profile::Owner, parent, false).unwrap();
    r.archive_by_user(Profile::Owner, orphan).await.unwrap();
    assert_eq!(r.archive_list(Profile::Owner).unwrap().len(), 2);
    r.shutdown();
}

#[tokio::test]
async fn a_tree_child_is_saved_and_restored_at_the_top_level() {
    let dir = TmpDir::new("tree-child");
    let a = Runner::with_store(Config::default(), dir.0.clone());
    let parent = a.create_thread(Profile::Owner, thread_req("alpha", CommandSpec::Shell)).unwrap();
    let child = a
        .create_thread(Profile::Owner, CreateThread { parent: Some(parent), ..thread_req("beta", CommandSpec::Shell) })
        .unwrap();
    assert_eq!(a.thread_info(Profile::Owner, child).unwrap().parent, Some(parent));
    a.shutdown();

    let b = Runner::with_store(Config::default(), dir.0.clone());
    let mut names: Vec<_> = offer(&b).into_iter().map(|s| s.name).collect();
    names.sort();
    assert_eq!(names, ["alpha", "beta"]);
    b.restore_saved(Profile::Owner, &[]).unwrap();
    assert!(b.list(Profile::Owner).iter().all(|s| s.parent.is_none()));
    b.shutdown();
}

/// A temporary folder that goes away at the end of a test, also when it fails
struct TmpDir(std::path::PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("roboport-runner-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Self(d)
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The file that a runner leaves with one live thread
fn save_live(dir: &TmpDir, s: crate::saved::SavedThread) {
    let file = crate::saved::SavedFile { live: vec![s], ..Default::default() };
    crate::saved::write(&dir.0.join("threads.json"), &file).unwrap();
}

fn offer(r: &Runner) -> Vec<SavedInfo> {
    r.saved_list(Profile::Owner).unwrap()
}

fn thread_req(name: &str, command: CommandSpec) -> CreateThread {
    CreateThread {
        name: Some(name.into()),
        cwd: Some("/".into()),
        command,
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    }
}

#[tokio::test]
async fn saved_threads_survive_a_stop_and_restore() {
    let dir = TmpDir::new("restore");
    let a = Runner::with_store(Config::default(), dir.0.clone());
    let sid = a.create_thread(Profile::Owner, thread_req("alpha", CommandSpec::Shell)).unwrap();
    a.new_tab(Profile::Owner, sid, None).unwrap();
    // A raw command and a helper thread are not saved
    plain_thread(&a);
    a.create_helper_for_test(sid, "sleep 5").unwrap();
    a.shutdown();
    // The stopped runner must not save its empty list
    a.save_if_changed();

    let b = Runner::with_store(Config::default(), dir.0.clone());
    let saved = offer(&b);
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].name.as_str(), saved[0].devvm, saved[0].harness.clone()), ("alpha", false, None));
    assert!(b.restore_saved(Profile::Remote, &[]).is_err());
    b.restore_saved(Profile::Owner, &[]).unwrap();
    let list = b.list(Profile::Owner);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].name.as_str(), list[0].tabs.len()), ("alpha", 2));
    assert!(offer(&b).is_empty());
    b.shutdown();

    // The restored thread was live when b stopped, so the next runner offers it once, not twice
    let c = Runner::with_store(Config::default(), dir.0.clone());
    assert_eq!(offer(&c).len(), 1);
    c.dismiss_saved(Profile::Owner).unwrap();
    assert!(offer(&Runner::with_store(Config::default(), dir.0.clone())).is_empty());
}

#[tokio::test]
async fn restore_adds_the_continue_arguments_of_the_harness() {
    let dir = TmpDir::new("resume");
    let mut config = Config::default();
    config.harness.insert(
        "h".into(),
        roboport_core::config::Harness {
            command: vec!["sh".into(), "-c".into(), "echo ARGS:\"$@\"; sleep 5".into(), "x".into()],
            prompt_arg: true,
            env: Default::default(),
            hooks: None,
            claude_hooks: false,
            continue_args: vec!["--continue".into()],
            resume_args: vec!["--resume".into(), "{id}".into()],
        },
    );
    let a = Runner::with_store(config.clone(), dir.0.clone());
    a.create_thread(Profile::Owner, thread_req("h1", CommandSpec::Harness { name: "h".into(), prompt: None })).unwrap();
    a.shutdown();

    let b = Runner::with_store(config, dir.0.clone());
    assert!(offer(&b)[0].resumes);
    b.restore_saved(Profile::Owner, &[]).unwrap();
    let sid = b.list(Profile::Owner)[0].id;
    let mut seen = Vec::new();
    for _ in 0..50 {
        seen = b.capture(Profile::Owner, sid).unwrap();
        if seen.iter().any(|l| l == "ARGS:--continue") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(seen.iter().any(|l| l == "ARGS:--continue"), "screen: {seen:?}");
    b.shutdown();
}

#[tokio::test]
async fn devvm_entries_are_listed_but_never_restored() {
    let dir = TmpDir::new("lost");
    let lost = crate::saved::SavedThread {
        name: "vm1".into(),
        named: true,
        cwd: "/".into(),
        harness: Some("claude".into()),
        tabs: vec!["1".into()],
        devvm: true,
        branch: Some("roboport/vm1-1-abcd".into()),
        claude_session: None,
    };
    save_live(&dir, lost);
    let r = Runner::with_store(Config::default(), dir.0.clone());
    let saved = offer(&r);
    assert_eq!(saved.len(), 1);
    assert!(saved[0].devvm && saved[0].branch.as_deref() == Some("roboport/vm1-1-abcd"));
    r.restore_saved(Profile::Owner, &[]).unwrap();
    assert!(r.list(Profile::Owner).is_empty());
    assert_eq!(offer(&r).len(), 1);
    assert!(r.dismiss_saved(Profile::Remote).is_err());
    r.dismiss_saved(Profile::Owner).unwrap();
    assert!(offer(&r).is_empty());
    assert!(offer(&Runner::with_store(Config::default(), dir.0.clone())).is_empty());
    r.shutdown();
}

#[tokio::test]
async fn saved_messages_work_over_the_protocol() {
    let dir = TmpDir::new("proto");
    save_live(
        &dir,
        crate::saved::SavedThread {
            name: "s".into(),
            named: false,
            cwd: "/".into(),
            harness: None,
            tabs: vec!["main".into(), "logs".into()],
            devvm: false,
            branch: None,
            claude_session: None,
        },
    );
    let r = Runner::with_store(Config::default(), dir.0.clone());
    // A remote client cannot see the names and folders of naked threads
    let mut remote = connect(&r, Profile::Remote).await;
    let err = remote.request(&ClientMsg::ListSaved, |_| None::<()>).await.unwrap_err();
    assert!(err.to_string().contains("only the owner"), "{err}");
    let err = remote.request(&ClientMsg::DismissSaved, |_| None::<()>).await.unwrap_err();
    assert!(err.to_string().contains("only the owner"), "{err}");
    let mut c = connect(&r, Profile::Owner).await;
    let pick = |m: ServerMsg| match m {
        ServerMsg::Saved(l) => Some(l),
        _ => None,
    };
    assert_eq!(c.request(&ClientMsg::ListSaved, pick).await.unwrap().len(), 1);
    assert!(c.request(&ClientMsg::RestoreSaved { ids: Vec::new() }, pick).await.unwrap().is_empty());
    let list = r.list(Profile::Owner);
    assert_eq!(list.len(), 1);
    // The restored tabs keep their names
    let tabs: Vec<&str> = list[0].tabs.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tabs, ["main", "logs"]);
    r.shutdown();
}

#[tokio::test]
async fn remote_cannot_use_a_project_with_more_access() {
    let cfg = Config::parse("[project.wide.network]\npresets = [\"full\"]\n").unwrap();
    let dir = TmpDir::new("wide");
    let wide = dir.0.join("wide");
    std::fs::create_dir_all(&wide).unwrap();
    let runner = Runner::new(cfg);
    let req = CreateThread {
        name: None,
        cwd: Some(wide),
        command: CommandSpec::Shell,
        isolation: Isolation::DevVm,
        size: Size::new(40, 10),
        parent: None,
    };
    let e = runner.create_thread(Profile::Remote, req).unwrap_err().to_string();
    assert!(e.contains("project wide") && e.contains("any public domain"), "{e}");
}

#[tokio::test]
async fn review_needs_a_devvm_thread() {
    let runner = Runner::new(Config::default());
    let req = CreateThread {
        name: None,
        cwd: None,
        command: CommandSpec::Shell,
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    let sid = runner.create_thread(Profile::Owner, req).unwrap();
    let e = runner.review(Profile::Owner, sid).await.unwrap_err().to_string();
    assert!(e.contains("not a DevVM thread"), "{e}");
    // A remote client cannot see a naked thread at all
    let e = runner.review(Profile::Remote, sid).await.unwrap_err().to_string();
    assert!(e.contains("no such thread"), "{e}");
    let e = runner.check_unfetched(Profile::Owner, 999).await.unwrap_err().to_string();
    assert!(e.contains("no such thread"), "{e}");
    // No VM means no count, never 0
    assert_eq!(runner.thread_info(Profile::Owner, sid).unwrap().unfetched, None);
    assert_eq!(runner.thread_info(Profile::Owner, sid).unwrap().dirty, None);
    let e = runner.check_branch(Profile::Owner, sid).await.unwrap_err().to_string();
    assert!(e.contains("not a DevVM thread"), "{e}");
    runner.shutdown();
}

// ---- done mark ----

fn sh_thread(runner: &std::sync::Arc<Runner>, script: &str) -> ThreadId {
    let req = CreateThread {
        name: None,
        cwd: Some("/".into()),
        command: argv(script),
        isolation: Isolation::Naked,
        size: Size::new(40, 10),
        parent: None,
    };
    runner.create_thread(Profile::Owner, req).unwrap()
}

fn done_of(runner: &Runner, sid: ThreadId) -> Option<DoneBy> {
    runner.thread_info(Profile::Owner, sid).unwrap().done
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timeout: {what}");
}

fn first_pane(runner: &Runner, sid: ThreadId) -> PaneId {
    runner.thread_info(Profile::Owner, sid).unwrap().tabs[0].panes[0].id
}

fn key(c: char) -> InputEvent {
    InputEvent::Key(KeyEvent::new(KeyCode::Char(c), 0))
}

#[tokio::test]
async fn done_mark_is_set_and_removed() {
    let runner = Runner::new(Config::default());
    let sid = sh_thread(&runner, "sleep 30");
    assert_eq!(done_of(&runner, sid), None);
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    assert_eq!(done_of(&runner, sid), Some(DoneBy::User));
    runner.mark_done(Profile::Owner, sid, false, false, None).unwrap();
    assert_eq!(done_of(&runner, sid), None);
    // A remote client cannot see a naked thread, so it cannot mark it
    let e = runner.mark_done(Profile::Remote, sid, true, false, None).unwrap_err().to_string();
    assert!(e.contains("no such thread"), "{e}");
    runner.shutdown();
}

#[tokio::test]
async fn an_agent_hint_never_replaces_or_removes_a_user_mark() {
    let runner = Runner::new(Config::default());
    let sid = sh_thread(&runner, "sleep 30");
    runner.mark_done(Profile::Owner, sid, true, true, Some("all tests pass\x1b[2J")).unwrap();
    let info = runner.thread_info(Profile::Owner, sid).unwrap();
    assert_eq!((info.done, info.done_recap.as_deref()), (Some(DoneBy::Agent), Some("all tests pass[2J")));
    // The user confirms the hint
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    assert_eq!(done_of(&runner, sid), Some(DoneBy::User));
    runner.mark_done(Profile::Owner, sid, true, true, Some("again")).unwrap();
    runner.mark_done(Profile::Owner, sid, false, true, None).unwrap();
    assert_eq!(done_of(&runner, sid), Some(DoneBy::User));
    runner.shutdown();
}

#[tokio::test]
async fn keys_and_pastes_clear_the_mark_but_focus_and_wheel_do_not() {
    let runner = Runner::new(Config::default());
    let sid = sh_thread(&runner, "cat");
    let pane = first_pane(&runner, sid);
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    runner.input(Profile::Owner, pane, InputEvent::Focus(true)).unwrap();
    let wheel = MouseEvent { kind: MouseKind::ScrollUp, col: 1, row: 1, mods: 0 };
    runner.input(Profile::Owner, pane, InputEvent::Mouse(wheel)).unwrap();
    assert_eq!(done_of(&runner, sid), Some(DoneBy::User));
    runner.input(Profile::Owner, pane, key('a')).unwrap();
    assert_eq!(done_of(&runner, sid), None);
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    runner.input(Profile::Owner, pane, InputEvent::Paste("x".into())).unwrap();
    assert_eq!(done_of(&runner, sid), None);
    runner.shutdown();
}

#[tokio::test]
async fn a_redraw_keeps_the_mark_and_new_work_clears_it() {
    let runner = Runner::new(Config::default());
    // Plain output first, then a progress report that starts work
    let sid = sh_thread(&runner, "sleep 0.6; printf 'redraw'; sleep 0.6; printf '\\033]9;4;3\\007'; sleep 30");
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    until("output", || runner.capture(Profile::Owner, sid).unwrap().iter().any(|l| l.contains("redraw"))).await;
    assert_eq!(done_of(&runner, sid), Some(DoneBy::User));
    until("work starts", || done_of(&runner, sid).is_none()).await;
    assert_eq!(runner.thread_info(Profile::Owner, sid).unwrap().status, AgentStatus::Working);
    runner.shutdown();
}

#[tokio::test]
async fn a_waiting_hook_clears_the_mark() {
    let runner = Runner::new(Config::default());
    let sid = sh_thread(&runner, "sleep 0.6; printf '\\033]7701;roboport;question\\007'; sleep 30");
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    until("question", || done_of(&runner, sid).is_none()).await;
    assert_eq!(runner.thread_info(Profile::Owner, sid).unwrap().status, AgentStatus::Question);
    runner.shutdown();
}

#[tokio::test]
async fn a_new_tab_clears_the_mark() {
    let runner = Runner::new(Config::default());
    let sid = sh_thread(&runner, "sleep 30");
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    runner.new_tab(Profile::Owner, sid, Some(argv("sleep 30"))).unwrap();
    assert_eq!(done_of(&runner, sid), None);
    runner.shutdown();
}

#[tokio::test]
async fn done_hook_in_a_pane_gives_an_agent_hint_that_the_user_can_confirm() {
    let runner = Runner::new(Config::default());
    let sid = sh_thread(&runner, "sleep 0.4; printf '\\033]7701;roboport;done\\007'; sleep 30");
    until("done hint", || done_of(&runner, sid).is_some()).await;
    assert_eq!(done_of(&runner, sid), Some(DoneBy::Agent));
    // The hint stops nothing
    assert_ne!(runner.thread_info(Profile::Owner, sid).unwrap().status, AgentStatus::Exited);
    runner.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    assert_eq!(done_of(&runner, sid), Some(DoneBy::User));
    runner.shutdown();
}

const CONVERSATION: &str = "08ded164-0078-48e5-9104-466c4a74a73c";

fn id_harness() -> Config {
    let mut config = Config::default();
    let script = format!("printf '\\033]7701;roboport;session={CONVERSATION}\\007'; echo ARGS:\"$@\"; sleep 5");
    config.harness.insert(
        "h".into(),
        roboport_core::config::Harness {
            command: vec!["sh".into(), "-c".into(), script, "x".into()],
            prompt_arg: true,
            env: Default::default(),
            hooks: None,
            claude_hooks: false,
            continue_args: vec!["--continue".into()],
            resume_args: vec!["--resume".into(), "{id}".into()],
        },
    );
    config
}

async fn screen_has(r: &Runner, sid: ThreadId, line: &str) -> bool {
    for _ in 0..50 {
        if r.capture(Profile::Owner, sid).unwrap().iter().any(|l| l == line) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn restore_resumes_the_conversation_that_a_hook_reported() {
    let dir = TmpDir::new("resume-id");
    let a = Runner::with_store(id_harness(), dir.0.clone());
    let sid = a
        .create_thread(Profile::Owner, thread_req("h1", CommandSpec::Harness { name: "h".into(), prompt: None }))
        .unwrap();
    assert!(screen_has(&a, sid, "ARGS:").await);
    a.shutdown();
    // The id is in the saved file
    let file: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.0.join("threads.json")).unwrap()).unwrap();
    assert_eq!(file["live"][0]["claude_session"], CONVERSATION);

    let b = Runner::with_store(id_harness(), dir.0.clone());
    b.restore_saved(Profile::Owner, &[]).unwrap();
    let sid = b.list(Profile::Owner)[0].id;
    assert!(screen_has(&b, sid, &format!("ARGS:--resume {CONVERSATION}")).await);
    b.shutdown();
}

#[tokio::test]
async fn a_harness_with_no_resume_args_continues_the_last_conversation() {
    let dir = TmpDir::new("resume-none");
    let mut config = id_harness();
    config.harness.get_mut("h").unwrap().resume_args.clear();
    let a = Runner::with_store(config.clone(), dir.0.clone());
    let sid = a
        .create_thread(Profile::Owner, thread_req("h1", CommandSpec::Harness { name: "h".into(), prompt: None }))
        .unwrap();
    assert!(screen_has(&a, sid, "ARGS:").await);
    a.shutdown();
    let b = Runner::with_store(config, dir.0.clone());
    b.restore_saved(Profile::Owner, &[]).unwrap();
    let sid = b.list(Profile::Owner)[0].id;
    assert!(screen_has(&b, sid, "ARGS:--continue").await);
    b.shutdown();
}

#[tokio::test]
async fn a_bad_conversation_id_is_refused_before_a_process_starts() {
    let runner = Runner::new(id_harness());
    let cmd = CommandSpec::ResumeId { name: "h".into(), id: "x; touch /tmp/pwned".into() };
    let e = runner.create_thread(Profile::Owner, thread_req("bad", cmd)).unwrap_err().to_string();
    assert!(e.contains("not a conversation id"), "{e}");
    assert!(runner.list(Profile::Owner).is_empty());
    let mut none = id_harness();
    none.harness.get_mut("h").unwrap().resume_args.clear();
    let cmd = CommandSpec::ResumeId { name: "h".into(), id: CONVERSATION.into() };
    let e = Runner::new(none).create_thread(Profile::Owner, thread_req("n", cmd)).unwrap_err().to_string();
    assert!(e.contains("cannot resume one conversation"), "{e}");
}

// ---- archive ----

fn archive_req(runner: &std::sync::Arc<Runner>, name: &str, cmd: CommandSpec) -> ThreadId {
    runner.create_thread(Profile::Owner, thread_req(name, cmd)).unwrap()
}

#[tokio::test]
async fn an_archived_thread_is_stopped_kept_and_restored_with_its_conversation() {
    let dir = TmpDir::new("archive");
    let r = Runner::with_store(id_harness(), dir.0.clone());
    let sid = archive_req(&r, "api", CommandSpec::Harness { name: "h".into(), prompt: None });
    assert!(screen_has(&r, sid, "ARGS:").await);
    r.mark_done(Profile::Owner, sid, true, true, Some("tests pass")).unwrap();
    let id = r.archive_now(sid).unwrap();
    assert!(r.list(Profile::Owner).is_empty(), "the thread stopped");

    let list = r.archive_list(Profile::Owner).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].id, list[0].name.as_str(), list[0].mark().as_str()), (id, "api", "resumes conversation"));
    assert!(list[0].last_screen.is_empty());
    let shown = r.archive_show(Profile::Owner, id).unwrap();
    assert!(shown.last_screen.iter().any(|l| l == "ARGS:"), "{:?}", shown.last_screen);
    assert_eq!(shown.done_recap.as_deref(), Some("tests pass"));

    let new = r.archive_restore(Profile::Owner, id).unwrap();
    assert!(screen_has(&r, new, &format!("ARGS:--resume {CONVERSATION}")).await);
    assert!(r.archive_list(Profile::Owner).unwrap().is_empty());
    assert!(r.archive_restore(Profile::Owner, id).is_err());
    r.shutdown();
}

#[tokio::test]
async fn a_failed_archive_write_stops_nothing() {
    let dir = TmpDir::new("archive-nowrite");
    std::fs::create_dir_all(&dir.0).unwrap();
    let blocker = dir.0.join("file");
    std::fs::write(&blocker, b"x").unwrap();
    let r = Runner::with_store(Config::default(), blocker.join("sub"));
    let sid = plain_thread(&r);
    assert!(r.archive_now(sid).is_err());
    assert_eq!(r.list(Profile::Owner).len(), 1);
    r.shutdown();
}

#[tokio::test]
async fn a_devvm_record_shows_the_branch_and_cannot_restart() {
    let dir = TmpDir::new("archive-vm");
    let rec = crate::saved::ArchiveRecord {
        id: 4,
        thread: crate::saved::SavedThread {
            name: "vm1".into(),
            named: true,
            cwd: "/".into(),
            harness: Some("claude".into()),
            tabs: vec!["1".into()],
            devvm: true,
            branch: Some("roboport/vm1-1-abcd".into()),
            claude_session: None,
        },
        archived_at: 1,
        done_recap: None,
        last_screen: vec!["bye".into()],
    };
    crate::saved::write(
        &dir.0.join("threads.json"),
        &crate::saved::SavedFile { archive: vec![rec], ..Default::default() },
    )
    .unwrap();
    let r = Runner::with_store(Config::default(), dir.0.clone());
    let list = r.archive_list(Profile::Owner).unwrap();
    assert_eq!(list[0].mark(), "lost (DevVM), branch roboport/vm1-1-abcd");
    let e = r.archive_restore(Profile::Owner, 4).unwrap_err().to_string();
    assert!(e.contains("roboport/vm1-1-abcd") && e.contains("VM disk is deleted"), "{e}");
    // The record stays after a failed restore
    assert_eq!(r.archive_list(Profile::Owner).unwrap().len(), 1);
    assert!(r.list(Profile::Owner).is_empty());
    r.shutdown();
}

#[tokio::test]
async fn only_the_owner_uses_the_archive_over_the_protocol() {
    let dir = TmpDir::new("archive-proto");
    let r = Runner::with_store(Config::default(), dir.0.clone());
    let sid = plain_thread(&r);
    r.archive_now(sid).unwrap();
    let mut remote = connect(&r, Profile::Remote).await;
    for msg in
        [ClientMsg::ListArchive, ClientMsg::ShowArchive(1), ClientMsg::RestoreArchive(1), ClientMsg::RemoveArchive(1)]
    {
        let e = remote.request(&msg, |_| None::<()>).await.unwrap_err();
        assert!(e.to_string().contains("only the owner"), "{e}");
    }
    let mut owner = connect(&r, Profile::Owner).await;
    let pick = |m: ServerMsg| match m {
        ServerMsg::Archive(l) => Some(l),
        _ => None,
    };
    assert_eq!(owner.request(&ClientMsg::ListArchive, pick).await.unwrap().len(), 1);
    assert_eq!(owner.request(&ClientMsg::ShowArchive(1), pick).await.unwrap().len(), 1);
    assert!(owner.request(&ClientMsg::RemoveArchive(1), pick).await.unwrap().is_empty());
    assert!(owner.request(&ClientMsg::RemoveArchive(1), pick).await.is_err());
    r.shutdown();
}

#[tokio::test]
async fn a_user_archive_needs_no_done_mark() {
    let dir = TmpDir::new("user-archive");
    let r = Runner::with_store(id_harness(), dir.0.clone());
    let sid = archive_req(&r, "api", CommandSpec::Harness { name: "h".into(), prompt: None });
    assert!(screen_has(&r, sid, "ARGS:").await);
    // No mark done and no wait: the user asked for it
    r.archive_by_user(Profile::Owner, sid).await.unwrap();
    assert!(r.list(Profile::Owner).is_empty(), "the thread stopped");
    assert_eq!(r.archive_list(Profile::Owner).unwrap().len(), 1);
    r.shutdown();
}

#[tokio::test]
async fn a_user_archive_keeps_helpers_safe() {
    let dir = TmpDir::new("user-archive-helper");
    let r = Runner::with_store(id_harness(), dir.0.clone());
    let parent = plain_thread(&r);
    let helper = r.create_helper_for_test(parent, "sleep 5").unwrap();
    let e = r.archive_by_user(Profile::Owner, parent).await.unwrap_err().to_string();
    assert!(e.contains("helper threads"), "{e}");
    let e = r.archive_by_user(Profile::Owner, helper).await.unwrap_err().to_string();
    assert!(e.contains("helper thread cannot be archived"), "{e}");
    assert_eq!(r.list(Profile::Owner).len(), 2, "both threads still run");
    assert!(r.archive_list(Profile::Owner).unwrap().is_empty());
    r.shutdown();
}

#[tokio::test]
async fn the_agent_api_kills_helpers_but_not_tree_children() {
    let r = Runner::new(Config::default());
    let parent = plain_thread(&r);
    let helper = r.create_helper_for_test(parent, "sleep 30").unwrap();
    let sub = r.create_helper_for_test(helper, "sleep 30").unwrap();
    let tree = r
        .create_thread(Profile::Owner, CreateThread { parent: Some(helper), ..thread_req("t", CommandSpec::Shell) })
        .unwrap();
    r.kill_helper(helper).unwrap();
    let left: Vec<_> = r.list(Profile::Owner).into_iter().map(|t| t.id).collect();
    assert!(left.contains(&parent) && left.contains(&tree), "{left:?}");
    assert!(!left.contains(&helper) && !left.contains(&sub), "{left:?}");
    r.shutdown();
}

#[tokio::test]
async fn only_the_owner_archives() {
    let dir = TmpDir::new("user-archive-owner");
    let r = Runner::with_store(id_harness(), dir.0.clone());
    let sid = plain_thread(&r);
    let e = r.archive_by_user(Profile::Remote, sid).await.unwrap_err().to_string();
    assert!(e.contains("only the owner"), "{e}");
    assert_eq!(r.list(Profile::Owner).len(), 1);
    r.shutdown();
}

// ---- archive timer ----

fn timer_config() -> Config {
    let mut c = Config::default();
    c.runner.archive_after = 1;
    c
}

async fn tick_for(r: &std::sync::Arc<Runner>, secs: f64) {
    let end = tokio::time::Instant::now() + Duration::from_secs_f64(secs);
    while tokio::time::Instant::now() < end {
        r.archive_tick();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_thread_that_the_user_marked_is_archived_after_the_time() {
    let dir = TmpDir::new("timer");
    let r = Runner::with_store(timer_config(), dir.0.clone());
    let sid = plain_thread(&r);
    // Not marked: nothing happens
    tick_for(&r, 1.3).await;
    assert_eq!(r.list(Profile::Owner).len(), 1);
    r.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    until("archived", || {
        r.archive_tick();
        r.list(Profile::Owner).is_empty()
    })
    .await;
    tick_for(&r, 0.3).await;
    let list = r.archive_list(Profile::Owner).unwrap();
    assert_eq!(list.len(), 1);
    r.shutdown();
}

#[tokio::test]
async fn a_hint_of_the_agent_never_starts_the_timer() {
    let dir = TmpDir::new("timer-hint");
    let r = Runner::with_store(timer_config(), dir.0.clone());
    let sid = plain_thread(&r);
    r.mark_done(Profile::Owner, sid, true, true, Some("done")).unwrap();
    tick_for(&r, 2.5).await;
    assert_eq!(r.list(Profile::Owner).len(), 1);
    assert!(r.archive_list(Profile::Owner).unwrap().is_empty());
    r.shutdown();
}

#[tokio::test]
async fn a_thread_on_screen_is_not_archived_until_the_client_leaves() {
    let dir = TmpDir::new("timer-view");
    let r = Runner::with_store(timer_config(), dir.0.clone());
    let sid = plain_thread(&r);
    r.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    let view = View { conn: 77, thread: sid, viewport: Size::new(40, 10), seen: Default::default() };
    r.attach(Profile::Owner, &view).unwrap();
    tick_for(&r, 2.5).await;
    assert_eq!(r.list(Profile::Owner).len(), 1);
    r.detach(77);
    until("archived", || {
        r.archive_tick();
        r.list(Profile::Owner).is_empty()
    })
    .await;
    r.shutdown();
}

#[tokio::test]
async fn a_thread_with_helpers_is_not_archived_and_shows_a_warning() {
    let dir = TmpDir::new("timer-helper");
    let r = Runner::with_store(timer_config(), dir.0.clone());
    let sid = plain_thread(&r);
    r.create_helper_for_test(sid, "sleep 30").unwrap();
    r.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    tick_for(&r, 2.5).await;
    assert_eq!(r.list(Profile::Owner).len(), 2);
    let info = r.thread_info(Profile::Owner, sid).unwrap();
    assert_eq!(info.archive_hold.as_deref(), Some("has helper threads"));
    r.shutdown();
}

#[tokio::test]
async fn a_new_input_stops_the_archive() {
    let dir = TmpDir::new("timer-input");
    let r = Runner::with_store(timer_config(), dir.0.clone());
    let sid = sh_thread(&r, "cat");
    let pane = first_pane(&r, sid);
    r.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    r.input(Profile::Owner, pane, key('x')).unwrap();
    tick_for(&r, 1.5).await;
    assert_eq!(r.list(Profile::Owner).len(), 1);
    r.shutdown();
}

#[tokio::test]
async fn the_timer_is_off_with_zero() {
    let dir = TmpDir::new("timer-off");
    let mut c = Config::default();
    c.runner.archive_after = 0;
    let r = Runner::with_store(c, dir.0.clone());
    let sid = plain_thread(&r);
    r.mark_done(Profile::Owner, sid, true, false, None).unwrap();
    tick_for(&r, 1.5).await;
    assert_eq!(r.list(Profile::Owner).len(), 1);
    r.shutdown();
}

/// Whether a `SetClipboard` arrives within `wait`
async fn gets_clipboard(c: &mut Connection, wait: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + wait;
    while let Ok(Ok(Some(msg))) = tokio::time::timeout_at(deadline, c.recv()).await {
        if matches!(msg, ServerMsg::SetClipboard(_)) {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn only_the_focused_pane_can_copy() {
    let copy = r"sleep 1; printf '\033]52;c;aGk=\007'; sleep 5";
    for (background, expected) in [(false, true), (true, false)] {
        let runner = Runner::new(Config::default());
        let mut c = connect(&runner, Profile::Owner).await;
        let id = c
            .request(&create(copy, Isolation::Naked), |m| match m {
                ServerMsg::Created(id) => Some(id),
                _ => None,
            })
            .await
            .unwrap();
        c.send(&ClientMsg::Attach { thread: id, viewport: Size::new(40, 10) }).await.unwrap();
        if background {
            // A new tab takes the focus, so the first pane is in the background
            c.send(&ClientMsg::NewTab { thread: id, command: Some(argv("sleep 5")) }).await.unwrap();
        }
        assert_eq!(gets_clipboard(&mut c, Duration::from_secs(3)).await, expected, "background: {background}");
    }
}

// ---- kitty images ----

#[tokio::test]
async fn images_go_to_the_client_once_and_drop_on_a_thread_change() {
    let dir = TmpDir::new("images");
    let r = Runner::with_store(timer_config(), dir.0.clone());
    r.set_outer_colors(OuterColors { images: Some((8, 16)), ..Default::default() });
    // 16 x 32 pixels
    let png =
        "iVBORw0KGgoAAAANSUhEUgAAABAAAAAgCAYAAAAbifjMAAAAGElEQVR42mNgGAWjYBSMglEwCkbBKEAFAAggAAFO0dv3AAAAAElFTkSuQmCC";
    let sid = sh_thread(&r, &format!("printf '\\033_Ga=T,f=100,i=1,q=2;{png}\\033\\\\'; sleep 30"));
    let view = View { conn: 5, thread: sid, viewport: Size::new(40, 10), seen: Default::default() };
    r.attach(Profile::Owner, &view).unwrap();
    let mut sent = HashMap::new();
    let mut first = Vec::new();
    until("image", || {
        first = r.render_images(&view, &mut sent);
        !first.is_empty()
    })
    .await;
    assert!(matches!(&first[0], ServerMsg::ImageData(d) if d.width == 16 && d.height == 32));
    assert!(
        matches!(&first[1], ServerMsg::Placements { list, .. } if list.len() == 1 && list[0].cols == 2 && list[0].rows == 2)
    );
    let ServerMsg::ImageData(d) = &first[0] else { unreachable!() };
    let image = d.id;
    // Nothing changed: nothing is sent again
    assert!(r.render_images(&view, &mut sent).is_empty());
    // Another thread: the client frees the images of the first one
    let other = sh_thread(&r, "sleep 30");
    let view = View { conn: 5, thread: other, viewport: Size::new(40, 10), seen: Default::default() };
    r.attach(Profile::Owner, &view).unwrap();
    let out = r.render_images(&view, &mut sent);
    assert!(out.iter().any(|m| matches!(m, ServerMsg::ImageDrop(ids) if ids == &[image])), "{out:?}");
    assert!(out.iter().any(|m| matches!(m, ServerMsg::Placements { list, .. } if list.is_empty())));
    assert!(r.render_images(&view, &mut sent).is_empty());
    r.shutdown();
}
