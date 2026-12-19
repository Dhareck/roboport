//! Tests of the IDE state

use super::*;
use roboport_proto::agent::ApprovalLine;

fn key(c: CK) -> Event {
    Event::Key(CKE::new(c, CM::NONE))
}

fn app() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    let info = ApprovalInfo {
        id: 7,
        thread: 1,
        title: "asks".into(),
        lines: vec![ApprovalLine { wider: true, text: "+ domain pypi.org".into() }],
    };
    app.on_server(ServerMsg::Approval(info));
    (app, rx)
}

fn sent(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) -> Vec<ClientMsg> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

#[test]
fn notification_click_shows_the_thread() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    app.threads.insert(2, ThreadInfo { id: 2, ..Default::default() });
    app.on_notify_click(9);
    assert_eq!(app.attached, None);
    app.on_notify_click(2);
    assert_eq!(app.attached, Some(2));
    assert!(sent(&mut rx).iter().any(|m| matches!(m, ClientMsg::Attach { thread: 2, .. })));
}

#[test]
fn helpers_nest_under_their_parent() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    let mk = |id, parent| ThreadInfo {
        id,
        name: format!("s{id}"),
        project: Some("p".into()),
        status: AgentStatus::Working,
        parent,
        last_activity: now(),
        ..Default::default()
    };
    // 1 has helpers 2 and 4, 2 has helper 3, and the parent of 5 is gone
    for s in [mk(1, None), mk(2, Some(1)), mk(3, Some(2)), mk(4, Some(1)), mk(5, Some(9))] {
        app.threads.insert(s.id, s);
    }
    let rows: Vec<String> = app
        .tree_items()
        .into_iter()
        .filter_map(|(it, lead)| match it {
            Item::Thread(id) => Some(format!("{lead}{id}")),
            _ => None,
        })
        .collect();
    assert_eq!(rows, ["├ 1", "│ ├ 2", "│ │ └ 3", "│ └ 4", "└ 5"]);
    assert_eq!(app.ordered_threads(), [1, 2, 3, 4, 5]);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let text: Vec<String> =
        (0..10).map(|y| (0..30).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect();
    assert!(text.iter().any(|l| l.contains("│ │ └ s3")));
    app.folded.insert(1);
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let row1: String = (0..30).map(|x| buf[(x, 1)].symbol().to_string()).collect();
    assert!(row1.contains("s1 +3"), "{row1}");
    assert_eq!(app.items().len(), 3);
    assert_eq!(app.descendants(1), 3);
}

#[test]
fn band_is_outside_the_panes() {
    let (app, _rx) = app();
    let a = app.areas(Rect::new(0, 0, 100, 30));
    let band = a.approval.unwrap();
    assert_eq!(band.y + band.height, 30);
    assert!(a.panes.y + a.panes.height <= band.y);
    assert!(a.sidebar.is_none_or(|s| s.y + s.height <= band.y));
}

#[test]
fn keys_go_only_to_the_band() {
    let (mut app, mut rx) = app();
    sent(&mut rx);
    // Not armed yet: nothing happens
    app.on_event(key(CK::Char('y')));
    assert_eq!(app.approvals.len(), 1);
    app.approvals[0].1 = Instant::now() - APPROVAL_ARM;
    app.on_event(key(CK::Char('x')));
    app.on_event(key(CK::Enter));
    assert!(sent(&mut rx).iter().all(|m| !matches!(m, ClientMsg::Input { .. } | ClientMsg::Approve { .. })));
    app.on_event(key(CK::Char('y')));
    assert!(app.approvals.is_empty());
    assert!(sent(&mut rx).contains(&ClientMsg::Approve { id: 7, allow: true }));
}

#[test]
fn resize_keys_repeat_while_the_menu_is_open() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    let tab =
        TabInfo { id: 1, name: "1".into(), layout: Layout::Pane(5), active_pane: 5, zoomed: None, panes: Vec::new() };
    app.threads.insert(1, ThreadInfo { id: 1, tabs: vec![tab], ..Default::default() });
    app.attached = Some(1);
    app.prefix_pending = true;
    let shift = |c| Event::Key(CKE::new(CK::Char(c), CM::SHIFT));
    app.on_event(shift('H'));
    assert!(app.prefix_pending);
    app.on_event(shift('J'));
    assert!(app.prefix_pending);
    let want = |dir, cells| ClientMsg::ResizePane { pane: 5, dir, cells };
    assert_eq!(sent(&mut rx), [want(SplitDir::Horizontal, -1), want(SplitDir::Vertical, 1)]);
    app.on_event(key(CK::Esc));
    assert!(!app.prefix_pending);
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(CME { kind, column, row, modifiers: CM::NONE })
}

#[test]
fn dragging_a_split_line_sends_the_cell_delta() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.hits.push((Rect::new(40, 0, 1, 20), Hit::Split { first: 1, second: 2, vertical: true }));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 40, 5));
    assert!(app.drag.is_some());
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 43, 5));
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 43, 9));
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 41, 9));
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 41, 9));
    assert!(app.drag.is_none());
    let want = |cells| ClientMsg::ResizeSplit { first: 1, second: 2, cells };
    assert_eq!(sent(&mut rx), [want(3), want(-2)]);
}

#[test]
fn dragging_the_sidebar_edge_changes_the_width() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    app.sync_viewport();
    sent(&mut rx);
    app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 40, 4));
    assert_eq!(app.sidebar_width, 40);
    assert_eq!(app.viewport.cols, 59);
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 2, 4));
    assert_eq!(app.sidebar_width, MIN_SIDEBAR);
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 99, 4));
    assert_eq!(app.sidebar_width, 79);
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 99, 4));
    assert!(app.drag.is_none());
}

fn two_tab_app() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    let tab = |id: u64, panes: &[u64]| TabInfo {
        id,
        name: id.to_string(),
        layout: Layout::Pane(panes[0]),
        active_pane: panes[0],
        zoomed: None,
        panes: panes
            .iter()
            .map(|&p| PaneInfo { id: p, title: String::new(), status: AgentStatus::Idle, exit_code: None })
            .collect(),
    };
    app.threads.insert(1, ThreadInfo { id: 1, tabs: vec![tab(1, &[11, 12]), tab(2, &[21])], ..Default::default() });
    app.attached = Some(1);
    (app, rx)
}

fn sample_review() -> Review {
    Review {
        branch: "roboport/x-1-abcd".into(),
        base: "aaaa".into(),
        tip: "bbbb".into(),
        commits: 1,
        unfetched: Some(1),
        stat: " a | 1 +\n".into(),
        diff: (0..40).map(|i| format!("+line {i}\n")).collect(),
        ..Default::default()
    }
}

#[test]
fn prefix_braces_move_the_active_tab() {
    let (mut app, mut rx) = two_tab_app();
    app.prefix_pending = true;
    app.on_event(key(CK::Char('}')));
    assert_eq!(sent(&mut rx), [ClientMsg::MoveTab { thread: 1, from: 0, to: 1 }]);
    // Both keys wrap at the ends
    app.prefix_pending = true;
    app.on_event(key(CK::Char('{')));
    assert_eq!(sent(&mut rx), [ClientMsg::MoveTab { thread: 1, from: 0, to: 1 }]);
    app.threads.get_mut(&1).unwrap().active_tab = 1;
    app.prefix_pending = true;
    app.on_event(key(CK::Char('}')));
    assert_eq!(sent(&mut rx), [ClientMsg::MoveTab { thread: 1, from: 1, to: 0 }]);
    assert!(app.keymap.rows(KeyContext::Prefix, |_| true).iter().any(|(k, _)| k == "{/}"));
}

#[test]
fn moving_a_tab_needs_two_tabs() {
    let (mut app, mut rx) = two_tab_app();
    app.threads.get_mut(&1).unwrap().tabs.truncate(1);
    app.prefix_pending = true;
    app.on_event(key(CK::Char('}')));
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn review_key_works_on_devvm_threads_only() {
    let (mut app, mut rx) = two_tab_app();
    app.prefix_pending = true;
    app.on_event(key(CK::Char('G')));
    assert!(sent(&mut rx).is_empty() && app.review_pending.is_none());
    app.threads.get_mut(&1).unwrap().isolation = Isolation::DevVm;
    app.prefix_pending = true;
    app.on_event(key(CK::Char('G')));
    assert_eq!(sent(&mut rx), [ClientMsg::Review(1)]);
    assert_eq!(app.review_pending, Some(1));
    app.on_server(ServerMsg::Reviewed(sample_review()));
    assert!(matches!(app.overlay, Some(Overlay::Review(_))));
    assert_eq!(app.review_pending, None);
}

#[test]
fn late_review_answer_is_ignored() {
    let (mut app, _rx) = two_tab_app();
    app.on_server(ServerMsg::Reviewed(sample_review()));
    assert!(app.overlay.is_none());
}

#[test]
fn review_popup_keys() {
    let (mut app, mut rx) = two_tab_app();
    app.review_pending = Some(1);
    app.on_server(ServerMsg::Reviewed(sample_review()));
    let scroll = |app: &App| match &app.overlay {
        Some(Overlay::Review(v)) => v.scroll,
        _ => panic!("no popup"),
    };
    app.on_event(key(CK::Char('j')));
    app.on_event(key(CK::Down));
    assert_eq!(scroll(&app), 2);
    app.on_event(key(CK::Char('k')));
    app.on_event(key(CK::Up));
    app.on_event(key(CK::Up));
    assert_eq!(scroll(&app), 0);
    app.on_event(key(CK::End));
    let end = scroll(&app);
    app.on_event(key(CK::PageDown));
    assert_eq!(scroll(&app), end);
    app.on_event(key(CK::Home));
    assert_eq!(scroll(&app), 0);
    assert!(sent(&mut rx).is_empty());
    // esc closes and sends nothing
    app.on_event(key(CK::Esc));
    assert!(app.overlay.is_none() && sent(&mut rx).is_empty());
    // enter fetches and closes
    app.review_pending = Some(1);
    app.on_server(ServerMsg::Reviewed(sample_review()));
    app.on_event(key(CK::Enter));
    assert!(app.overlay.is_none());
    assert_eq!(sent(&mut rx), [ClientMsg::Fetch(1)]);
}

#[test]
fn review_view_cleans_and_expands_text() {
    let mut r = sample_review();
    r.diff = "+a\tb\x1b[2J\n".into();
    r.removed = 4;
    let v = overlay::ReviewView::new(1, r);
    assert!(v.lines.iter().any(|(l, _)| l == "+a    b"));
    assert!(v.lines.iter().all(|(l, _)| !l.contains('\x1b')));
    assert!(v.summary().contains("4 characters removed"));
}

#[test]
fn sidebar_tag_never_shows_unknown_as_zero() {
    use crate::ui::vm_tag;
    let s = |iso, branch: Option<&str>, n| ThreadInfo {
        isolation: iso,
        branch: branch.map(Into::into),
        unfetched: n,
        ..Default::default()
    };
    assert_eq!(vm_tag(&s(Isolation::Naked, None, None)), "");
    assert_eq!(vm_tag(&s(Isolation::DevVm, Some("b"), Some(3))), " vm:3");
    assert_eq!(vm_tag(&s(Isolation::DevVm, Some("b"), Some(0))), " vm");
    assert_eq!(vm_tag(&s(Isolation::DevVm, Some("b"), None)), " vm:?");
    assert_eq!(vm_tag(&s(Isolation::DevVm, None, None)), " vm");
}

fn start_search(app: &mut App) {
    app.prefix_pending = true;
    app.on_event(key(CK::Char('/')));
}

#[test]
fn search_sends_the_query_and_steps() {
    let (mut app, mut rx) = two_tab_app();
    start_search(&mut app);
    assert!(app.search.as_ref().is_some_and(|s| s.pane == 11 && s.editing));
    app.on_event(key(CK::Char('a')));
    app.on_event(key(CK::Char('b')));
    app.on_event(key(CK::Backspace));
    app.on_event(key(CK::Enter));
    assert!(!app.search.as_ref().unwrap().editing);
    app.on_event(key(CK::Char('n')));
    app.on_event(key(CK::Char('N')));
    assert_eq!(
        sent(&mut rx),
        [
            ClientMsg::Search { pane: 11, query: "a".into() },
            ClientMsg::Search { pane: 11, query: "ab".into() },
            ClientMsg::Search { pane: 11, query: "a".into() },
            ClientMsg::SearchStep { pane: 11, forward: true },
            ClientMsg::SearchStep { pane: 11, forward: false },
        ]
    );
}

#[test]
fn search_esc_goes_back_to_the_live_view() {
    let (mut app, mut rx) = two_tab_app();
    app.screens.insert(11, Default::default());
    start_search(&mut app);
    app.on_event(key(CK::Char('x')));
    app.on_event(key(CK::Esc));
    assert!(app.search.is_none());
    assert_eq!(sent(&mut rx), [ClientMsg::Search { pane: 11, query: "x".into() }, ClientMsg::SearchEnd(11)]);
    // Keys go to the pane again
    app.on_event(key(CK::Char('q')));
    assert!(matches!(sent(&mut rx).as_slice(), [ClientMsg::Input { pane: 11, .. }]));
}

#[test]
fn search_with_an_empty_query_ends_on_enter() {
    let (mut app, mut rx) = two_tab_app();
    start_search(&mut app);
    app.on_event(key(CK::Enter));
    assert!(app.search.is_none());
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn search_ends_when_the_active_pane_changes() {
    let (mut app, mut rx) = two_tab_app();
    app.screens.insert(11, Default::default());
    start_search(&mut app);
    app.threads.get_mut(&1).unwrap().tabs[0].active_pane = 12;
    app.on_event(key(CK::Char('x')));
    assert!(app.search.is_none());
    let out = sent(&mut rx);
    assert_eq!(out[0], ClientMsg::SearchEnd(11));
    assert!(matches!(out[1], ClientMsg::Input { pane: 12, .. }));
}

#[test]
fn search_field_and_matches_are_drawn() {
    let (mut app, _rx) = two_tab_app();
    app.sidebar_visible = false;
    let mut screen = PaneScreen::default();
    screen.apply(roboport_proto::PaneUpdate {
        pane: 11,
        size: Size::new(20, 3),
        lines: vec![(
            0,
            "ab".chars()
                .map(|ch| roboport_proto::Cell { ch, flags: roboport_proto::flags::MATCH, ..Default::default() })
                .collect(),
        )],
        cursor: Default::default(),
        display_offset: 2,
        search: Some(roboport_proto::SearchInfo { current: 2, total: 5 }),
    });
    app.screens.insert(11, screen);
    start_search(&mut app);
    app.on_event(key(CK::Char('a')));
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
    t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = t.backend().buffer();
    let rows: Vec<String> =
        (0..10).map(|y| (0..60).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>()).collect();
    let field = rows.iter().find(|r| r.contains("/a")).expect("search field");
    assert!(field.contains("2/5"), "{field}");
    let y = rows.iter().position(|r| r.contains("ab")).unwrap() as u16;
    let row = &rows[y as usize];
    let x = row[..row.find("ab").unwrap()].chars().count() as u16;
    assert_eq!(buf[(x, y)].bg, crate::theme::th().selection_bg);
}

#[test]
fn tab_buttons_close_and_create_tabs() {
    let (mut app, mut rx) = two_tab_app();
    app.hits.push((Rect::new(0, 0, 10, 1), Hit::Tab(0)));
    app.hits.push((Rect::new(30, 0, 3, 1), Hit::NewTab));
    app.hits.push((Rect::new(40, 0, 3, 1), Hit::PaneButton(Command::SplitRight)));
    app.on_event(mouse(MouseEventKind::Down(CMB::Middle), 3, 0));
    assert_eq!(sent(&mut rx), [ClientMsg::ClosePane(11), ClientMsg::ClosePane(12)]);
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 31, 0));
    assert_eq!(sent(&mut rx), [ClientMsg::NewTab { thread: 1, command: None }]);
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 41, 0));
    assert_eq!(sent(&mut rx), [ClientMsg::Split { pane: 11, dir: SplitDir::Horizontal, command: None }]);
}

fn three_tab_bar() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (mut app, rx) = two_tab_app();
    let t = app.threads.get_mut(&1).unwrap().tabs[1].clone();
    app.threads.get_mut(&1).unwrap().tabs.push(TabInfo { id: 3, ..t });
    for i in 0..3 {
        app.hits.push((Rect::new(i as u16 * 10, 0, 10, 1), Hit::Tab(i)));
    }
    (app, rx)
}

#[test]
fn dragging_a_tab_moves_it_on_release() {
    let (mut app, mut rx) = three_tab_bar();
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 3, 0));
    assert_eq!(sent(&mut rx), [ClientMsg::SelectTab { thread: 1, index: 0 }]);
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 15, 0));
    assert!(matches!(app.drag, Some(Drag::Tab { from: 0, to: 1, swap: false })));
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 25, 0));
    assert_eq!(app.pointer(), "grabbing");
    // Nothing moves before the release
    assert!(sent(&mut rx).is_empty());
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 25, 0));
    assert_eq!(sent(&mut rx), [ClientMsg::MoveTab { thread: 1, from: 0, to: 2 }]);
    assert!(app.drag.is_none());
}

#[test]
fn the_swap_marks_both_tabs() {
    let (mut app, _rx) = three_tab_bar();
    app.drag = Some(Drag::Tab { from: 2, to: 0, swap: true });
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    app.term_size = Size::new(80, 20);
    app.sidebar_visible = false;
    t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let cells: Vec<String> = (0..80).map(|x| t.backend().buffer()[(x, 0)].symbol().to_owned()).collect();
    let row = cells.concat();
    let col = |c: &str| cells.iter().position(|s| s == c).unwrap() as u16;
    // The left tab points right, the right tab points left, whichever tab you drag
    assert_eq!((row.matches('>').count(), row.matches('<').count()), (1, 1), "{row}");
    assert!(row.find('>') < row.find('<'), "{row}");
    let bg = |x: u16| t.backend().buffer()[(x, 0)].bg;
    assert_eq!(bg(col(">")), bg(col("<")));
    // The tab between them keeps its normal look
    assert_ne!(bg(col(">")), bg((col(">") + col("<")) / 2));
}

#[test]
fn dragging_a_tab_with_alt_swaps_it() {
    let (mut app, mut rx) = three_tab_bar();
    let ev = |kind, column| Event::Mouse(CME { kind, column, row: 0, modifiers: CM::ALT });
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 3, 0));
    sent(&mut rx);
    app.on_event(ev(MouseEventKind::Drag(CMB::Left), 25));
    assert!(matches!(app.drag, Some(Drag::Tab { from: 0, to: 2, swap: true })));
    app.on_event(ev(MouseEventKind::Up(CMB::Left), 25));
    assert_eq!(sent(&mut rx), [ClientMsg::SwapTabs { thread: 1, a: 0, b: 2 }]);
}

#[test]
fn a_tab_drag_off_the_bar_goes_to_the_nearest_end() {
    let (mut app, mut rx) = three_tab_bar();
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 15, 0));
    sent(&mut rx);
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 80, 9));
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 80, 9));
    assert_eq!(sent(&mut rx), [ClientMsg::MoveTab { thread: 1, from: 1, to: 2 }]);
}

#[test]
fn a_click_on_a_tab_does_not_move_it() {
    let (mut app, mut rx) = three_tab_bar();
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 15, 0));
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 15, 0));
    // A drag back to the first place also moves nothing
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 15, 0));
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 25, 0));
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 15, 0));
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 15, 0));
    assert_eq!(
        sent(&mut rx),
        [ClientMsg::SelectTab { thread: 1, index: 1 }, ClientMsg::SelectTab { thread: 1, index: 1 }]
    );
}

#[test]
fn a_tab_drag_ends_when_the_tab_is_gone() {
    let (mut app, mut rx) = three_tab_bar();
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 25, 0));
    sent(&mut rx);
    app.threads.get_mut(&1).unwrap().tabs.truncate(1);
    app.on_event(mouse(MouseEventKind::Drag(CMB::Left), 3, 0));
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 3, 0));
    assert!(app.drag.is_none());
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn the_drop_mark_shows_in_the_tab_bar() {
    let (mut app, _rx) = three_tab_bar();
    app.drag = Some(Drag::Tab { from: 0, to: 2, swap: false });
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    app.term_size = Size::new(80, 20);
    app.sidebar_visible = false;
    t.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let row: String = (0..80).map(|x| t.backend().buffer()[(x, 0)].symbol().to_owned()).collect();
    assert_eq!(row.matches('|').count(), 1, "{row}");
}

#[test]
fn popup_buttons_act_like_keys_and_outside_clicks_close() {
    let (mut app, mut rx) = two_tab_app();
    app.overlay = Some(Overlay::ConfirmKill(1));
    app.popup = Some(Rect::new(10, 10, 40, 5));
    app.hits.push((Rect::new(11, 13, 8, 1), Hit::Key('y')));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 12, 13));
    assert!(app.overlay.is_none());
    assert_eq!(sent(&mut rx), [ClientMsg::KillThread { id: 1, with_helpers: false }]);
    // Outside click closes; inside click on no button keeps the popup
    app.overlay = Some(Overlay::ConfirmKill(1));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 20, 11));
    assert!(app.overlay.is_some());
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 1, 1));
    assert!(app.overlay.is_none());
    // The composer keeps its text on an outside click
    app.open_composer();
    app.popup = Some(Rect::new(10, 10, 40, 5));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 1, 1));
    assert!(matches!(app.overlay, Some(Overlay::Composer(_))));
}

#[test]
fn right_click_opens_the_thread_menu() {
    let (mut app, mut rx) = two_tab_app();
    app.hits.push((Rect::new(0, 2, 20, 1), Hit::Sidebar(1)));
    assert_eq!(app.items(), [Item::Project("~".into()), Item::Thread(1)]);
    app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 2));
    let Some(Overlay::Menu(menu)) = &app.overlay else { panic!("no menu") };
    assert_eq!(menu.target, MenuTarget::Thread(1));
    // Delete is the 5th entry
    app.on_event(key(CK::Char('j')));
    app.on_event(key(CK::Char('j')));
    app.on_event(key(CK::Char('j')));
    app.on_event(key(CK::Char('j')));
    app.on_event(key(CK::Enter));
    assert!(matches!(app.overlay, Some(Overlay::ConfirmKill(1))));
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn the_thread_menu_keys_work_in_any_case() {
    let (mut app, mut rx) = two_tab_app();
    app.hits.push((Rect::new(0, 2, 20, 1), Hit::Sidebar(1)));
    app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 2));
    app.on_event(key(CK::Char('A')));
    assert!(sent(&mut rx).contains(&ClientMsg::ArchiveThread(1)));
    assert!(app.overlay.is_none());
}

#[test]
fn the_thread_menu_marks_done() {
    let (mut app, mut rx) = two_tab_app();
    app.hits.push((Rect::new(0, 2, 20, 1), Hit::Sidebar(1)));
    app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 2));
    app.on_event(key(CK::Char('d')));
    assert!(sent(&mut rx).iter().any(|m| matches!(m, ClientMsg::MarkDone { thread: 1, done: true, .. })));
}

#[test]
fn the_thread_menu_lists_its_keys() {
    let (mut app, _rx) = two_tab_app();
    app.hits.push((Rect::new(0, 2, 20, 1), Hit::Sidebar(1)));
    app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 2));
    let Some(Overlay::Menu(menu)) = &app.overlay else { panic!("no menu") };
    let keys: Vec<char> = menu.items.iter().map(|i| i.key).collect();
    assert_eq!(keys, ['o', 'r', 'd', 'a', 'x']);
}

fn project_app() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    let mk = |id, act, cwd: &str| ThreadInfo {
        id,
        name: format!("s{id}"),
        project: Some("web".into()),
        cwd: cwd.into(),
        status: AgentStatus::Working,
        last_activity: act,
        ..Default::default()
    };
    app.threads.insert(1, mk(1, 10, "/tmp/old"));
    app.threads.insert(2, mk(2, 20, "/tmp/new"));
    (app, rx)
}

#[test]
fn a_child_in_another_project_is_a_root_of_its_own_project() {
    let (mut app, _rx) = project_app();
    let mut child = app.threads[&2].clone();
    child.project = Some("api".into());
    child.parent = Some(1);
    app.threads.insert(2, child);
    assert_eq!(
        app.items(),
        [Item::Project("api".into()), Item::Thread(2), Item::Project("web".into()), Item::Thread(1)]
    );
    assert_eq!(app.hidden_in_project("api"), 1);
}

#[test]
fn project_plus_shows_on_hover_and_opens_the_composer() {
    let (mut app, _rx) = project_app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let at = |term: &ratatui::Terminal<ratatui::backend::TestBackend>, x: u16, y: u16| {
        term.backend().buffer()[ratatui::layout::Position::new(x, y)].symbol().to_string()
    };
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let w = app.sidebar_width;
    // No plus until the pointer is on the row
    assert_eq!(at(&term, w - 1, 0), " ");
    // Hover the name: the plus shows at the right corner
    app.on_event(mouse(MouseEventKind::Moved, 3, 0));
    assert_eq!(app.hover, Some(Hit::Sidebar(0)));
    assert_eq!(app.pointer(), "pointer");
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    assert_eq!(at(&term, w - 1, 0), "+");
    // Hover the plus cell itself: the plus stays, and the footer hints at the action
    app.on_event(mouse(MouseEventKind::Moved, w - 1, 0));
    assert_eq!(app.hover, Some(Hit::ProjectPlus(0)));
    assert_eq!(app.pointer(), "pointer");
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    assert_eq!(at(&term, w - 1, 0), "+");
    let footer: String = (0..w).map(|x| at(&term, x, 29)).collect();
    assert!(footer.contains("new thread"), "{footer}");
    // Click the plus: the composer opens at the folder of the most recent thread
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), w - 1, 0));
    let Some(Overlay::Composer(c)) = &app.overlay else { panic!("no composer") };
    assert_eq!(c.dir.text, "/tmp/new");
    // Click the name: it folds the project, and no composer opens
    app.overlay = None;
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 3, 0));
    assert!(app.overlay.is_none());
    assert!(app.folded_projects.contains("web"));
}

#[test]
fn folding_a_project_hides_its_thread_rows() {
    let (mut app, _rx) = done_app(vec![
        mk_done(1, None, AgentStatus::Working, None),
        mk_done(2, Some(1), AgentStatus::Working, None),
        mk_done(3, None, AgentStatus::Idle, Some(DoneBy::User)),
        mk_done(4, None, AgentStatus::Idle, Some(DoneBy::User)),
    ]);
    // Without folding: busy threads show, quiet threads rest in the "more" row
    assert_eq!(shown(&app), ["s1", "s2", "more2"]);
    app.folded_projects.insert("p".into());
    // Folding hides every thread row and the "more" row
    assert!(shown(&app).is_empty());
    // The count of hidden rows counts helpers too
    assert_eq!(app.hidden_in_project("p"), 4);
}

#[test]
fn a_folded_project_shows_only_the_attached_thread_of_it() {
    let mut other = mk_done(2, None, AgentStatus::Working, None);
    other.project = Some("q".into());
    let (mut app, _rx) = done_app(vec![mk_done(1, None, AgentStatus::Working, None), other]);
    app.folded_projects.insert("p".into());
    // With no thread of the project attached, it shows no thread row
    assert_eq!(app.items(), vec![Item::Project("p".into()), Item::Project("q".into()), Item::Thread(2)]);
    assert_eq!(app.hidden_in_project("p"), 1);
    // The attached thread of the folded project shows under it, alone
    app.attached = Some(1);
    assert_eq!(
        app.items(),
        vec![Item::Project("p".into()), Item::Thread(1), Item::Project("q".into()), Item::Thread(2)]
    );
    let tree = app.tree_items();
    let prefix = tree.iter().find(|(it, _)| *it == Item::Thread(1)).map(|(_, p)| p.clone());
    assert_eq!(prefix.as_deref(), Some("└ "));
    assert_eq!(app.hidden_in_project("p"), 0);
    // Opening a thread of another project hides it again
    app.attached = Some(2);
    assert_eq!(app.items(), vec![Item::Project("p".into()), Item::Project("q".into()), Item::Thread(2)]);
    assert_eq!(app.hidden_in_project("p"), 1);
}

#[test]
fn selection_can_land_on_project_rows_and_tab_folds() {
    let (mut app, _rx) = done_app(vec![mk_done(1, None, AgentStatus::Working, None)]);
    app.focus = Focus::Sidebar;
    assert_eq!(app.items(), vec![Item::Project("p".into()), Item::Thread(1)]);
    // j and k move over the project row too
    app.move_selection(1);
    assert_eq!(app.items()[app.selected], Item::Thread(1));
    app.move_selection(-1);
    assert_eq!(app.items()[app.selected], Item::Project("p".into()));
    // tab on a project row folds it, space unfolds it again
    app.on_event(key(CK::Tab));
    assert!(app.folded_projects.contains("p"));
    app.on_event(key(CK::Char(' ')));
    assert!(app.folded_projects.is_empty());
}

#[test]
fn the_project_menu_folds_and_unfolds() {
    let (mut app, _rx) = done_app(vec![mk_done(1, None, AgentStatus::Working, None)]);
    // The project row is the first row
    app.hits.push((Rect::new(0, 0, 20, 1), Hit::Sidebar(0)));
    app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 0));
    let Some(Overlay::Menu(menu)) = &app.overlay else { panic!("no menu") };
    assert_eq!(menu.target, MenuTarget::Project("p".into()));
    assert_eq!(menu.items.len(), 1);
    assert_eq!(menu.items[0].label, "fold");
    assert_eq!(menu.items[0].key, 'f');
    app.on_event(key(CK::Char('f')));
    assert!(app.folded_projects.contains("p"));
    assert!(app.overlay.is_none());
    // Reopen the menu on the folded project: the entry says unfold
    app.on_event(mouse(MouseEventKind::Down(CMB::Right), 3, 0));
    let Some(Overlay::Menu(menu)) = &app.overlay else { panic!("no menu") };
    assert_eq!(menu.items[0].label, "unfold");
    app.on_event(key(CK::Enter));
    assert!(app.folded_projects.is_empty());
}

#[test]
fn folding_a_project_clears_the_expanded_state() {
    let (mut app, _rx) = done_app(vec![
        mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)),
        mk_done(2, None, AgentStatus::Idle, Some(DoneBy::User)),
    ]);
    app.expanded.insert("p".into());
    assert_eq!(shown(&app), ["s1", "s2"]);
    app.toggle_project("p");
    assert!(app.folded_projects.contains("p") && !app.expanded.contains("p"));
    app.toggle_project("p");
    assert!(app.folded_projects.is_empty());
    // Unfolding returns to the quiet view: the done threads rest again
    assert_eq!(shown(&app), ["more2"]);
}

#[test]
fn project_composer_picks_the_most_recent_thread_folder() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/start".into(), tx).unwrap();
    let mk = |id, project: Option<String>, cwd: &str, act| ThreadInfo {
        id,
        name: format!("s{id}"),
        project,
        cwd: cwd.into(),
        last_activity: act,
        ..Default::default()
    };
    app.threads.insert(1, mk(1, Some("web".into()), "/tmp/old", 10));
    app.threads.insert(2, mk(2, Some("web".into()), "/tmp/new", 20));
    app.threads.insert(3, mk(3, None, "/home", 30));
    let dir = |app: &App| match &app.overlay {
        Some(Overlay::Composer(c)) => c.dir.text.clone(),
        _ => panic!("no composer"),
    };
    app.open_composer_for_project("web");
    assert_eq!(dir(&app), "/tmp/new");
    // Threads without a git repo group under "~"
    app.open_composer_for_project("~");
    assert_eq!(dir(&app), "/home");
    // A project without threads falls back to the start folder
    app.open_composer_for_project("gone");
    assert_eq!(dir(&app), "/start");
}

fn draw_hits(app: &mut App, w: u16) -> Vec<(Rect, Hit)> {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 20)).unwrap();
    app.term_size = Size::new(w, 20);
    app.sidebar_visible = false;
    t.draw(|f| crate::ui::draw(f, app)).unwrap();
    app.hits.clone()
}

#[test]
fn pane_buttons_show_only_on_hover_and_never_overlap() {
    let (mut app, _rx) = two_tab_app();
    let hits = draw_hits(&mut app, 100);
    assert!(!hits.iter().any(|(_, h)| matches!(h, Hit::PaneButton(_))));
    let zone = hits.iter().find(|(_, h)| *h == Hit::ButtonZone).unwrap().0;
    app.hover = Some(Hit::ButtonZone);
    let hits = draw_hits(&mut app, 100);
    let bar: Vec<_> = hits.iter().filter(|(r, _)| r.y == zone.y && r.height == 1).collect();
    let n = bar.iter().filter(|(_, h)| matches!(h, Hit::PaneButton(_))).count();
    assert_eq!(n, 4);
    for (i, (a, ha)) in bar.iter().enumerate() {
        for (b, hb) in &bar[i + 1..] {
            let touch = a.intersects(*b);
            let zone_pair = matches!(ha, Hit::ButtonZone) || matches!(hb, Hit::ButtonZone);
            assert!(!touch || zone_pair, "{ha:?} overlaps {hb:?}");
        }
    }
    // A narrow bar has no room, so no buttons and no zone
    let hits = draw_hits(&mut app, 30);
    assert!(!hits.iter().any(|(_, h)| matches!(h, Hit::PaneButton(_) | Hit::ButtonZone)));
}

#[test]
fn closing_the_last_tab_asks_first() {
    let (mut app, mut rx) = two_tab_app();
    app.threads.get_mut(&1).unwrap().tabs.truncate(1);
    app.hits.push((Rect::new(0, 0, 10, 1), Hit::Tab(0)));
    app.on_event(mouse(MouseEventKind::Down(CMB::Middle), 3, 0));
    assert!(matches!(app.overlay, Some(Overlay::ConfirmKill(1))));
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn hover_redraws_only_when_the_part_changes() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.hits.push((Rect::new(0, 0, 10, 1), Hit::Sidebar(0)));
    app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
    app.dirty = false;
    app.on_event(mouse(MouseEventKind::Moved, 3, 0));
    assert!(app.dirty);
    app.dirty = false;
    app.on_event(mouse(MouseEventKind::Moved, 4, 0));
    assert!(!app.dirty);
    app.on_event(mouse(MouseEventKind::Moved, 30, 9));
    assert!(app.dirty);
    assert_eq!(app.pointer(), "ew-resize");
    app.on_event(mouse(MouseEventKind::Moved, 50, 9));
    assert_eq!(app.pointer(), "");
}

#[test]
fn the_approval_band_blocks_the_mouse() {
    let (mut app, mut rx) = app();
    sent(&mut rx);
    app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
    assert!(app.drag.is_none());
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn double_click_on_the_edge_hides_and_the_handle_shows() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    app.hits.push((Rect::new(30, 0, 1, 30), Hit::SidebarEdge));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
    app.on_event(mouse(MouseEventKind::Up(CMB::Left), 30, 4));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 30, 4));
    assert!(!app.sidebar_visible);
    assert!(app.areas(Rect::new(0, 0, 100, 30)).handle.is_some());
    app.hits.clear();
    app.hits.push((Rect::new(0, 0, 1, 30), Hit::SidebarHandle));
    app.on_event(mouse(MouseEventKind::Down(CMB::Left), 0, 3));
    assert!(app.sidebar_visible);
}

fn titled(statuses: &[AgentStatus], pane_title: &str) -> App {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    for (i, st) in statuses.iter().enumerate() {
        let id = i as u64 + 1;
        let pane = PaneInfo { id: 10 + id, title: pane_title.into(), status: *st, exit_code: None };
        let tab = TabInfo {
            id,
            name: "1".into(),
            layout: Layout::Pane(10 + id),
            active_pane: 10 + id,
            zoomed: None,
            panes: vec![pane],
        };
        app.threads.insert(id, ThreadInfo { id, status: *st, tabs: vec![tab], ..Default::default() });
    }
    app
}

#[test]
fn title_has_waiting_count_and_pane_title() {
    use AgentStatus::*;
    let mut app = titled(&[], "");
    assert_eq!(app.title(), "roboport");
    let mut app1 = titled(&[Idle], "fix the bug");
    app1.attached = Some(1);
    assert_eq!(app1.title(), "roboport - fix the bug");
    // A busy glyph is not part of the topic
    let mut busy = titled(&[Working], "\u{2810} fix the bug");
    busy.attached = Some(1);
    assert_eq!(busy.title(), "roboport - fix the bug");
    // All 4 waiting statuses count
    app = titled(&[Waiting, Question, Plan, Permission, Idle], "x");
    assert_eq!(app.title(), "roboport (4 waiting)");
    app.attached = Some(2);
    assert_eq!(app.title(), "roboport (4 waiting) - x");
    // No topic
    let mut plain = titled(&[Idle], "Claude Code");
    plain.attached = Some(1);
    assert_eq!(plain.title(), "roboport");
}

#[test]
fn pane_title_cannot_break_the_osc_sequence() {
    assert_eq!(clean_title("a\x1b\\b\x07c\nd"), "a\\bcd");
    assert_eq!(clean_title(&"x".repeat(80)), format!("{}...", "x".repeat(57)));
    assert_eq!(clean_title(&"x".repeat(60)), "x".repeat(60));
}

fn app_with_helper() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    for (id, parent) in [(1, None), (2, Some(1)), (3, None)] {
        app.threads.insert(id, ThreadInfo { id, parent, ..Default::default() });
    }
    (app, rx)
}

#[test]
fn kill_dialog_offers_helpers() {
    let (mut app, mut rx) = app_with_helper();
    app.overlay = Some(Overlay::ConfirmKill(1));
    app.on_event(key(CK::Char('a')));
    assert_eq!(sent(&mut rx), [ClientMsg::KillThread { id: 1, with_helpers: true }]);
    app.overlay = Some(Overlay::ConfirmKill(1));
    app.on_event(key(CK::Char('y')));
    assert_eq!(sent(&mut rx), [ClientMsg::KillThread { id: 1, with_helpers: false }]);
    // Draw the dialog with the helper count
    app.term_size = Size::new(80, 24);
    app.overlay = Some(Overlay::ConfirmKill(1));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let text: String = (0..24).flat_map(|y| (0..80).map(move |x| (x, y))).map(|(x, y)| buf[(x, y)].symbol()).collect();
    assert!(text.contains("It has 1 helper thread."), "{text}");
}

#[test]
fn review_popup_draws_without_control_characters() {
    let (mut app, _rx) = two_tab_app();
    let mut r = sample_review();
    r.diff = "+ok\n+\x1b]0;x\x07bad\n".into();
    app.term_size = Size::new(100, 30);
    app.overlay = Some(Overlay::Review(Box::new(overlay::ReviewView::new(1, r))));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let text: String = (0..30).flat_map(|y| (0..100).map(move |x| (x, y))).map(|(x, y)| buf[(x, y)].symbol()).collect();
    assert!(text.contains("+ok") && text.contains("enter fetch") && text.contains("1 commits"), "{text}");
    assert!(!text.chars().any(|c| c.is_control()));
    // A small terminal must not panic
    let mut small = ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 6)).unwrap();
    app.term_size = Size::new(20, 6);
    small.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
}

fn mk_done(id: u64, parent: Option<u64>, status: AgentStatus, done: Option<DoneBy>) -> ThreadInfo {
    ThreadInfo {
        id,
        name: format!("s{id}"),
        project: Some("p".into()),
        status,
        parent,
        last_activity: now(),
        done,
        ..Default::default()
    }
}

fn done_app(list: Vec<ThreadInfo>) -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cfg = Config::default();
    cfg.ui.notifications = false;
    let mut app = App::new(Mode::Ide, cfg, "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    for s in list {
        app.threads.insert(s.id, s);
    }
    (app, rx)
}

fn shown(app: &App) -> Vec<String> {
    app.items()
        .into_iter()
        .filter_map(|it| match it {
            Item::Thread(id) => Some(format!("s{id}")),
            Item::More { count, .. } => Some(format!("more{count}")),
            Item::Project(_) => None,
        })
        .collect()
}

#[test]
fn a_done_thread_collapses_at_once() {
    let (app, _rx) = done_app(vec![
        mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)),
        mk_done(2, None, AgentStatus::Idle, None),
        mk_done(3, None, AgentStatus::Exited, Some(DoneBy::Agent)),
    ]);
    // The idle thread that is not done stays: its last activity is new
    assert_eq!(shown(&app), ["s2", "more2"]);
}

#[test]
fn a_done_thread_stays_visible_when_it_is_attached_waits_or_has_a_busy_helper() {
    let (mut app, _rx) = done_app(vec![
        mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)),
        mk_done(2, None, AgentStatus::Question, Some(DoneBy::User)),
        mk_done(3, None, AgentStatus::Idle, Some(DoneBy::User)),
        mk_done(4, Some(3), AgentStatus::Working, None),
    ]);
    assert_eq!(shown(&app), ["s2", "s3", "s4", "more1"]);
    app.attached = Some(1);
    assert_eq!(shown(&app), ["s1", "s2", "s3", "s4"]);
}

#[test]
fn the_done_key_marks_confirms_and_removes() {
    let (mut app, mut rx) = done_app(vec![
        mk_done(1, None, AgentStatus::Working, None),
        mk_done(2, None, AgentStatus::Working, Some(DoneBy::Agent)),
        mk_done(3, None, AgentStatus::Working, Some(DoneBy::User)),
        mk_done(4, None, AgentStatus::Working, Some(DoneBy::Fetch)),
    ]);
    app.focus = Focus::Sidebar;
    let expect = |id: u64, done: bool, app: &mut App, rx: &mut _| {
        let idx = app.items().iter().position(|it| *it == Item::Thread(id)).unwrap();
        app.selected = idx;
        app.on_event(key(CK::Char('D')));
        let msg = ClientMsg::MarkDone { thread: id, done, hint: false, recap: None };
        assert_eq!(sent(rx), [msg], "thread {id}");
    };
    expect(1, true, &mut app, &mut rx);
    // The key turns a hint of the agent into a mark of the user
    expect(2, true, &mut app, &mut rx);
    expect(3, false, &mut app, &mut rx);
    expect(4, false, &mut app, &mut rx);
}

#[test]
fn the_prefix_menu_has_the_done_key() {
    let (app, _rx) = done_app(vec![]);
    assert!(app.keymap.rows(KeyContext::Prefix, |_| true).iter().any(|(k, _)| k == "D"));
}

#[test]
fn the_prefix_done_key_acts_on_the_thread_on_screen() {
    let (mut app, mut rx) = done_app(vec![mk_done(5, None, AgentStatus::Idle, None)]);
    app.attached = Some(5);
    app.prefix_pending = true;
    app.on_event(key(CK::Char('D')));
    assert_eq!(sent(&mut rx), [ClientMsg::MarkDone { thread: 5, done: true, hint: false, recap: None }]);
}

#[test]
fn a_new_recap_of_an_agent_gives_one_notice() {
    let (mut app, _rx) = done_app(vec![]);
    let mut s = mk_done(1, None, AgentStatus::Idle, Some(DoneBy::Agent));
    s.done_recap = Some("tests pass".into());
    app.threads.insert(1, s.clone());
    assert_eq!(app.done_notice(1, None), Some(("roboport: s1".into(), "tests pass".into())));
    // The same text again: no second notice
    assert_eq!(app.done_notice(1, Some(&s)), None);
    // A mark of the user has no notice, and a mark with no recap has none
    s.done = Some(DoneBy::User);
    app.threads.insert(1, s.clone());
    assert_eq!(app.done_notice(1, None), None);
    s.done = Some(DoneBy::Agent);
    s.done_recap = None;
    app.threads.insert(1, s);
    assert_eq!(app.done_notice(1, None), None);
}

#[test]
fn the_footer_note_shows_the_recap_of_the_selected_row() {
    let mut s = mk_done(1, None, AgentStatus::Idle, Some(DoneBy::Agent));
    s.done_recap = Some("tests pass".into());
    let (mut app, _rx) = done_app(vec![s]);
    app.attached = Some(1);
    app.focus = Focus::Sidebar;
    app.selected = app.items().iter().position(|it| *it == Item::Thread(1)).unwrap();
    assert_eq!(app.selected_note().as_deref(), Some("done: tests pass"));
    app.focus = Focus::Panes;
    assert_eq!(app.selected_note(), None);
}

#[test]
fn a_warning_mark_and_note_show_for_a_done_thread_that_would_not_be_archived() {
    let mut s = mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User));
    s.archive_hold = Some("3 commits not fetched".into());
    s.done_recap = Some("tests pass".into());
    let (mut app, _rx) = done_app(vec![s, mk_done(2, None, AgentStatus::Idle, Some(DoneBy::User))]);
    app.expanded.insert("p".into());
    app.focus = Focus::Sidebar;
    app.selected = app.items().iter().position(|it| *it == Item::Thread(1)).unwrap();
    // The warning wins over the recap
    assert_eq!(app.selected_note().as_deref(), Some("not archived: 3 commits not fetched"));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let rows: Vec<String> =
        (0..30).map(|y| (0..30).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>()).collect();
    let row = |name: &str| rows.iter().find(|r| r.contains(name)).cloned().unwrap_or_default();
    assert!(row("s1").contains("s1 !"), "{rows:?}");
    assert!(!row("s2").contains('!'), "{rows:?}");
}

#[test]
fn the_done_icon_shows_only_for_an_idle_done_thread() {
    let mut working = mk_done(2, None, AgentStatus::Working, Some(DoneBy::User));
    working.name = "busy".into();
    let (mut app, _rx) = done_app(vec![mk_done(1, None, AgentStatus::Idle, Some(DoneBy::User)), working]);
    // Both stay on screen, so the icons are on screen
    app.attached = Some(1);
    app.expanded.insert("p".into());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let rows: Vec<String> =
        (0..30).map(|y| (0..30).map(|x| buf[(x, y)].symbol().to_owned()).collect::<String>()).collect();
    let row = |name: &str| rows.iter().find(|r| r.contains(name)).cloned().unwrap_or_default();
    assert!(row("s1").contains('◉'), "{rows:?}");
    assert!(!row("busy").contains('◉'), "{rows:?}");
}

fn saved(name: &str, devvm: bool) -> SavedInfo {
    SavedInfo {
        id: 1,
        name: name.into(),
        cwd: "/".into(),
        harness: Some("claude".into()),
        devvm,
        branch: devvm.then(|| "roboport/x".to_string()),
        resumes: !devvm,
    }
}

#[test]
fn saved_popup_keys() {
    let (mut app, mut rx) = app_with_helper();
    app.on_server(ServerMsg::Saved(Vec::new()));
    assert!(app.overlay.is_none());
    app.on_server(ServerMsg::Saved(vec![saved("a", false), saved("b", true)]));
    assert!(matches!(app.overlay, Some(Overlay::Saved(_))));
    // Draw the popup
    app.term_size = Size::new(100, 30);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer().clone();
    let text: String = (0..30).flat_map(|y| (0..100).map(move |x| (x, y))).map(|(x, y)| buf[(x, y)].symbol()).collect();
    assert!(text.contains("2 threads from before the runner stopped"), "{text}");
    assert!(text.contains("(resumes)") && text.contains("lost (DevVM), branch roboport/x"), "{text}");
    // Other keys keep the popup
    app.on_event(key(CK::Char('x')));
    assert!(matches!(app.overlay, Some(Overlay::Saved(_))));
    app.on_event(key(CK::Char('r')));
    assert_eq!(sent(&mut rx), [ClientMsg::RestoreSaved { ids: Vec::new() }]);
    app.on_server(ServerMsg::Saved(vec![saved("b", true)]));
    app.on_event(key(CK::Char('d')));
    assert_eq!(sent(&mut rx), [ClientMsg::DismissSaved]);
    // Esc closes it without a message
    app.on_server(ServerMsg::Saved(vec![saved("b", true)]));
    app.on_event(key(CK::Esc));
    assert!(app.overlay.is_none() && sent(&mut rx).is_empty());
}

#[test]
fn kill_dialog_without_helpers_ignores_a() {
    let (mut app, mut rx) = app_with_helper();
    app.overlay = Some(Overlay::ConfirmKill(3));
    app.on_event(key(CK::Char('a')));
    assert!(sent(&mut rx).is_empty());
    assert!(app.overlay.is_none());
}

#[test]
fn escape_denies() {
    let (mut app, mut rx) = app();
    app.approvals[0].1 = Instant::now() - APPROVAL_ARM;
    app.on_event(key(CK::Esc));
    assert!(sent(&mut rx).contains(&ClientMsg::Approve { id: 7, allow: false }));
    app.on_server(ServerMsg::ApprovalDone(7));
    assert!(app.areas(Rect::new(0, 0, 100, 30)).approval.is_none());
}

/// Select the sidebar row of an item
fn select(app: &mut App, it: &Item) {
    app.focus = Focus::Sidebar;
    // Show the quiet threads too
    app.expanded.insert("~".into());
    app.selected = app.items().iter().position(|i| i == it).unwrap();
}

#[test]
fn sidebar_keys_are_the_menu_keys() {
    let (mut app, mut rx) = app_with_helper();
    select(&mut app, &Item::Thread(1));
    app.on_event(key(CK::Char('d')));
    assert!(matches!(sent(&mut rx)[..], [ClientMsg::MarkDone { thread: 1, done: true, .. }]));
    assert!(app.overlay.is_none(), "d marks done, it does not kill");
    app.on_event(key(CK::Char('a')));
    assert_eq!(sent(&mut rx), [ClientMsg::ArchiveThread(1)]);
    app.on_server(ServerMsg::Archived(7));
    assert_eq!(app.message.as_ref().map(|m| m.0.as_str()), Some("archived as record 7"));
    app.on_event(key(CK::Char('x')));
    assert!(matches!(app.overlay, Some(Overlay::ConfirmKill(1))));
    app.overlay = None;
    app.on_event(key(CK::Char('r')));
    assert!(matches!(app.overlay, Some(Overlay::Rename(1, _))));
    app.overlay = None;
    app.on_event(key(CK::Char('f')));
    assert!(app.folded.contains(&1));
    // A thread without helpers has no fold entry, so f does nothing
    select(&mut app, &Item::Thread(3));
    app.on_event(key(CK::Char('f')));
    assert!(!app.folded.contains(&3));
    app.on_event(key(CK::Char('o')));
    assert_eq!(app.attached, Some(3));
}

#[test]
fn f_folds_a_project_from_the_sidebar() {
    let (mut app, _rx) = app_with_helper();
    select(&mut app, &Item::Project("~".into()));
    app.on_event(key(CK::Char('f')));
    assert!(app.folded_projects.contains("~"));
    // Project rows have no thread actions
    app.on_event(key(CK::Char('x')));
    assert!(app.overlay.is_none());
}

fn scoped_app() -> (App, tokio::sync::mpsc::UnboundedReceiver<ClientMsg>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.term_size = Size::new(100, 30);
    app.scope = Some("web".into());
    let mk = |id, project: Option<&str>| ThreadInfo {
        id,
        name: format!("s{id}"),
        project: project.map(Into::into),
        status: AgentStatus::Working,
        last_activity: now() + id,
        ..Default::default()
    };
    app.on_server(ServerMsg::Threads(vec![mk(1, Some("web")), mk(2, Some("api")), mk(3, None)]));
    (app, rx)
}

#[test]
fn project_view_shows_only_its_project() {
    let (mut app, _rx) = scoped_app();
    assert_eq!(app.threads.keys().copied().collect::<Vec<_>>(), [1]);
    assert_eq!(app.others.keys().copied().collect::<Vec<_>>(), [2, 3]);
    // The most recent thread is 3, but it is in another project
    assert_eq!(app.attached, Some(1));
    assert_eq!(app.items(), [Item::Project("web".into()), Item::Thread(1)]);
    assert_eq!(app.ordered_threads(), [1]);
    assert!(app.title().starts_with("roboport: web"));
    // An update of another project does not show in the view
    app.on_server(ServerMsg::ThreadUpdated(ThreadInfo { id: 4, project: Some("api".into()), ..Default::default() }));
    assert!(!app.threads.contains_key(&4) && app.others.contains_key(&4));
    app.on_server(ServerMsg::ThreadRemoved(2));
    assert!(!app.others.contains_key(&2));
}

#[test]
fn project_view_header_stays_and_does_not_fold() {
    let (mut app, _rx) = scoped_app();
    app.on_server(ServerMsg::ThreadRemoved(1));
    assert_eq!(app.items(), [Item::Project("web".into())]);
    app.toggle_project("web");
    assert!(app.folded_projects.is_empty());
    assert!(app.menu_for(0, (0, 0)).is_none());
}

#[test]
fn project_view_notification_click_of_another_project_only_says_where() {
    let (mut app, _rx) = scoped_app();
    app.on_notify_click(2);
    assert_eq!(app.attached, Some(1));
    assert_eq!(app.message.as_ref().map(|m| m.0.as_str()), Some("thread s2 is in project api"));
}

#[test]
fn project_view_composer_refuses_another_project() {
    let root = std::env::temp_dir().join(format!("roboport-tui-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for d in ["web/.git", "web/src", "api/.git"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let (mut app, mut rx) = scoped_app();
    sent(&mut rx);
    let mut c = Composer::new(&app.config, &root.join("api")).with_scope(app.scope.clone());
    assert!(!app.submit_composer(&mut c));
    let e = c.error.clone().unwrap();
    assert_eq!(e, "folder is in project api, not web");
    c.dir.set("");
    assert!(!app.submit_composer(&mut c));
    c.dir.set(&root.join("web/src").to_string_lossy());
    assert!(app.submit_composer(&mut c));
    assert!(sent(&mut rx).iter().any(|m| matches!(m, ClientMsg::CreateThread(_))));
    // The full IDE takes any folder
    app.scope = None;
    let mut c = Composer::new(&app.config, &root.join("api")).with_scope(None);
    assert!(app.submit_composer(&mut c));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ide_remembers_the_project_it_showed() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(Mode::Ide, Config::default(), "/".into(), tx).unwrap();
    app.threads.insert(1, ThreadInfo { id: 1, project: Some("web".into()), ..Default::default() });
    app.threads.insert(2, ThreadInfo { id: 2, ..Default::default() });
    app.attach(1);
    assert_eq!(app.last_project.as_deref(), Some("web"));
    app.attach(2);
    assert_eq!(app.last_project.as_deref(), Some("~"));
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_event(key(CK::Char(c)));
    }
}

#[test]
fn palette_runs_the_selected_command() {
    let (mut app, mut rx) = two_tab_app();
    app.prefix_pending = true;
    app.on_event(key(CK::Char(':')));
    assert!(matches!(app.overlay, Some(Overlay::Palette(_))));
    type_text(&mut app, "split down");
    app.on_event(key(CK::Enter));
    assert!(app.overlay.is_none());
    assert!(matches!(sent(&mut rx)[..], [ClientMsg::Split { dir: SplitDir::Vertical, .. }]));
}

#[test]
fn palette_hides_commands_that_do_not_apply() {
    let (mut app, _rx) = two_tab_app();
    let has = |app: &App, c| app.palette_items("").contains(&c);
    assert!(!has(&app, Command::DevvmFetch));
    assert!(!has(&app, Command::PaletteOpen));
    assert!(has(&app, Command::TabSelect(1)) && !has(&app, Command::TabSelect(2)));
    app.threads.get_mut(&1).unwrap().isolation = Isolation::DevVm;
    assert!(has(&app, Command::DevvmFetch));
    // The command id matches too
    assert_eq!(app.palette_items("devvm.fetch").first(), Some(&Command::DevvmFetch));
    assert_eq!(app.key_label(Command::SplitRight).as_deref(), Some("<prefix>v"));
    assert_eq!(app.key_label(Command::FocusLeft).as_deref(), Some("<a-h>"));
}

#[test]
fn config_keys_change_the_bindings() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cfg = Config::default();
    cfg.keys.main.insert("<prefix>v".into(), "pane.zoom".into());
    cfg.keys.main.insert("<a-z>".into(), "pane.split_down".into());
    let mut app = App::new(Mode::Ide, cfg, "/".into(), tx).unwrap();
    let tab =
        TabInfo { id: 1, name: "1".into(), layout: Layout::Pane(5), active_pane: 5, zoomed: None, panes: Vec::new() };
    app.threads.insert(1, ThreadInfo { id: 1, tabs: vec![tab], ..Default::default() });
    app.attached = Some(1);
    app.prefix_pending = true;
    app.on_event(key(CK::Char('v')));
    app.on_event(Event::Key(CKE::new(CK::Char('z'), CM::ALT)));
    let msgs = sent(&mut rx);
    assert_eq!(msgs[0], ClientMsg::ToggleZoom(5));
    assert!(matches!(msgs[1], ClientMsg::Split { pane: 5, dir: SplitDir::Vertical, .. }));
    let mut bad = Config::default();
    bad.keys.main.insert("<prefix>v".into(), "pane.nope".into());
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    assert!(App::new(Mode::Ide, bad, "/".into(), tx).is_err());
}

#[test]
fn sidebar_keys_act_on_the_selected_row() {
    let (mut app, _rx) = two_tab_app();
    app.threads.insert(2, ThreadInfo { id: 2, name: "other".into(), last_activity: now(), ..Default::default() });
    app.focus = Focus::Sidebar;
    app.selected = app.items().iter().position(|it| *it == Item::Thread(2)).unwrap();
    app.on_event(key(CK::Char('r')));
    assert!(matches!(&app.overlay, Some(Overlay::Rename(2, b)) if b.text == "other"));
}

fn draw_rows(app: &mut App) -> (ratatui::Terminal<ratatui::backend::TestBackend>, Vec<String>) {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    app.term_size = Size::new(80, 20);
    app.sidebar_visible = false;
    t.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    let rows = (0..20).map(|y| (0..80).map(|x| buf[(x, y)].symbol().to_owned()).collect()).collect();
    (t, rows)
}

#[test]
fn one_tab_shows_like_a_window_title() {
    let (mut app, _rx) = two_tab_app();
    let s = app.threads.get_mut(&1).unwrap();
    s.tabs.truncate(1);
    s.tabs[0].panes[0].title = "nvim".into();
    s.tabs[0].panes[0].status = AgentStatus::Waiting;
    let full = Rect::new(0, 0, 80, 20);
    // The row stays for the buttons when the mouse is on
    assert!(app.areas(full).tabbar.is_some());
    let (t, rows) = draw_rows(&mut app);
    // No number and no highlight
    assert!(rows[0].starts_with("» ● nvim"), "{}", rows[0]);
    let buf = t.backend().buffer();
    let x = rows[0].chars().position(|c| c == 'n').unwrap() as u16;
    assert_eq!(buf[(x, 0)].bg, ratatui::style::Color::Reset);
    assert!(!buf[(x - 2, 0)].modifier.contains(ratatui::style::Modifier::REVERSED));
    assert!(app.hits.iter().any(|(_, h)| *h == Hit::NewTab));
    assert!(app.hits.iter().any(|(_, h)| *h == Hit::Tab(0)));
    app.config.ui.mouse = false;
    assert!(app.areas(full).tabbar.is_none());
}

#[test]
fn tabs_have_a_separator_and_idle_tabs_no_icon() {
    let (mut app, _rx) = two_tab_app();
    let (_, rows) = draw_rows(&mut app);
    assert_eq!(rows[0].matches('│').count(), 1, "{}", rows[0]);
    assert!(rows[0].starts_with("» 1  │ 2  "), "{}", rows[0]);
    assert!(!rows[0].contains('○'), "{}", rows[0]);
}

#[test]
fn the_active_tab_icon_is_inverted() {
    let (mut app, _rx) = two_tab_app();
    for t in &mut app.threads.get_mut(&1).unwrap().tabs {
        t.panes[0].status = AgentStatus::Waiting;
    }
    let (t, rows) = draw_rows(&mut app);
    let buf = t.backend().buffer();
    let dots: Vec<u16> = (0..80).filter(|&x| buf[(x, 0)].symbol() == "●").collect();
    assert_eq!(dots.len(), 2, "{}", rows[0]);
    let reversed = |x: u16| buf[(x, 0)].modifier.contains(ratatui::style::Modifier::REVERSED);
    assert!(reversed(dots[0]));
    assert!(!reversed(dots[1]));
    assert_eq!(buf[(dots[0], 0)].fg, crate::theme::th().waiting);
}

#[test]
fn the_tab_bar_can_go_below_the_panes() {
    let (mut app, _rx) = two_tab_app();
    app.config.ui.tabbar_position = roboport_core::config::TabbarPosition::Bottom;
    app.sidebar_visible = false;
    let a = app.areas(Rect::new(0, 0, 80, 20));
    assert_eq!(a.tabbar.unwrap().y, 19);
    assert_eq!((a.panes.y, a.panes.height), (0, 19));
    let (_, rows) = draw_rows(&mut app);
    assert!(rows[19].contains('│'), "{}", rows[19]);
}
