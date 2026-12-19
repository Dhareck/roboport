//! Named IDE commands: keys, the palette, mouse buttons and menus all run these

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    ThreadNew,
    TabNew,
    SplitRight,
    SplitDown,
    PaneClose,
    PaneZoom,
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    ResizeLeft,
    ResizeDown,
    ResizeUp,
    ResizeRight,
    TabPrev,
    TabNext,
    TabMoveLeft,
    TabMoveRight,
    /// Index from 0; the id and the key count from 1
    TabSelect(u8),
    ThreadNext,
    ThreadPrev,
    ThreadFind,
    ThreadOpen,
    ThreadRename,
    ThreadKill,
    ThreadDone,
    ThreadArchive,
    ThreadFoldHelpers,
    DevvmReview,
    DevvmFetch,
    ScrollUp,
    ScrollDown,
    Search,
    SidebarToggle,
    SidebarFocus,
    SidebarDown,
    SidebarUp,
    SidebarOpen,
    SidebarFold,
    SidebarLeave,
    PaletteOpen,
    Help,
    Quit,
}

use Command::*;

impl Command {
    /// All commands, in the order of the help and the palette
    pub const ALL: &[Command] = &[
        ThreadNew,
        TabNew,
        SplitRight,
        SplitDown,
        PaneClose,
        PaneZoom,
        FocusLeft,
        FocusDown,
        FocusUp,
        FocusRight,
        ResizeLeft,
        ResizeDown,
        ResizeUp,
        ResizeRight,
        TabPrev,
        TabNext,
        TabMoveLeft,
        TabMoveRight,
        TabSelect(0),
        TabSelect(1),
        TabSelect(2),
        TabSelect(3),
        TabSelect(4),
        TabSelect(5),
        TabSelect(6),
        TabSelect(7),
        TabSelect(8),
        ThreadNext,
        ThreadPrev,
        ThreadFind,
        ThreadOpen,
        ThreadRename,
        ThreadKill,
        ThreadDone,
        ThreadArchive,
        ThreadFoldHelpers,
        DevvmReview,
        DevvmFetch,
        ScrollUp,
        ScrollDown,
        Search,
        SidebarToggle,
        SidebarFocus,
        SidebarDown,
        SidebarUp,
        SidebarOpen,
        SidebarFold,
        SidebarLeave,
        PaletteOpen,
        Help,
        Quit,
    ];

    /// The stable name for the `[keys]` config table
    pub fn id(self) -> &'static str {
        match self {
            ThreadNew => "thread.new",
            TabNew => "tab.new",
            SplitRight => "pane.split_right",
            SplitDown => "pane.split_down",
            PaneClose => "pane.close",
            PaneZoom => "pane.zoom",
            FocusLeft => "pane.focus_left",
            FocusDown => "pane.focus_down",
            FocusUp => "pane.focus_up",
            FocusRight => "pane.focus_right",
            ResizeLeft => "pane.resize_left",
            ResizeDown => "pane.resize_down",
            ResizeUp => "pane.resize_up",
            ResizeRight => "pane.resize_right",
            TabPrev => "tab.prev",
            TabNext => "tab.next",
            TabMoveLeft => "tab.move_left",
            TabMoveRight => "tab.move_right",
            TabSelect(0) => "tab.select_1",
            TabSelect(1) => "tab.select_2",
            TabSelect(2) => "tab.select_3",
            TabSelect(3) => "tab.select_4",
            TabSelect(4) => "tab.select_5",
            TabSelect(5) => "tab.select_6",
            TabSelect(6) => "tab.select_7",
            TabSelect(7) => "tab.select_8",
            TabSelect(_) => "tab.select_9",
            ThreadNext => "thread.next",
            ThreadPrev => "thread.prev",
            ThreadFind => "thread.find",
            ThreadOpen => "thread.open",
            ThreadRename => "thread.rename",
            ThreadKill => "thread.kill",
            ThreadDone => "thread.toggle_done",
            ThreadArchive => "thread.archive",
            ThreadFoldHelpers => "thread.fold_helpers",
            DevvmReview => "devvm.review",
            DevvmFetch => "devvm.fetch",
            ScrollUp => "pane.scroll_up",
            ScrollDown => "pane.scroll_down",
            Search => "pane.search",
            SidebarToggle => "sidebar.toggle",
            SidebarFocus => "sidebar.focus",
            SidebarDown => "sidebar.down",
            SidebarUp => "sidebar.up",
            SidebarOpen => "sidebar.open",
            SidebarFold => "sidebar.fold",
            SidebarLeave => "sidebar.leave",
            PaletteOpen => "palette.open",
            Help => "help",
            Quit => "quit",
        }
    }

    pub fn from_id(id: &str) -> Option<Command> {
        Self::ALL.iter().copied().find(|c| c.id() == id)
    }

    /// Text for the palette, the help and the which-key menu
    pub fn title(self) -> String {
        match self {
            ThreadNew => "new thread".into(),
            TabNew => "new tab".into(),
            SplitRight => "split right".into(),
            SplitDown => "split down".into(),
            PaneClose => "close pane".into(),
            PaneZoom => "zoom pane".into(),
            FocusLeft => "focus pane left".into(),
            FocusDown => "focus pane below".into(),
            FocusUp => "focus pane above".into(),
            FocusRight => "focus pane right".into(),
            ResizeLeft => "resize pane left".into(),
            ResizeDown => "resize pane down".into(),
            ResizeUp => "resize pane up".into(),
            ResizeRight => "resize pane right".into(),
            TabPrev => "previous tab".into(),
            TabNext => "next tab".into(),
            TabMoveLeft => "move tab left".into(),
            TabMoveRight => "move tab right".into(),
            TabSelect(i) => format!("go to tab {}", i + 1),
            ThreadNext => "next thread".into(),
            ThreadPrev => "previous thread".into(),
            ThreadFind => "find thread".into(),
            ThreadOpen => "open thread".into(),
            ThreadRename => "rename thread".into(),
            ThreadKill => "kill thread".into(),
            ThreadDone => "mark thread done or undo".into(),
            ThreadArchive => "archive thread".into(),
            ThreadFoldHelpers => "fold or unfold helper threads".into(),
            DevvmReview => "review DevVM branch, then fetch".into(),
            DevvmFetch => "fetch DevVM branch".into(),
            ScrollUp => "scroll up".into(),
            ScrollDown => "scroll down".into(),
            Search => "search scrollback".into(),
            SidebarToggle => "toggle sidebar".into(),
            SidebarFocus => "focus sidebar".into(),
            SidebarDown => "select next row".into(),
            SidebarUp => "select previous row".into(),
            SidebarOpen => "open selected row".into(),
            SidebarFold => "fold or unfold selected row".into(),
            SidebarLeave => "back to the panes".into(),
            PaletteOpen => "command palette".into(),
            Help => "help".into(),
            Quit => "quit (threads keep running)".into(),
        }
    }

    /// Commands of one group share one row in the help and the which-key menu
    pub fn group(self) -> Option<&'static str> {
        Some(match self {
            FocusLeft | FocusDown | FocusUp | FocusRight => "focus pane",
            ResizeLeft | ResizeDown | ResizeUp | ResizeRight => "resize pane (repeats)",
            TabPrev | TabNext => "prev/next tab",
            TabMoveLeft | TabMoveRight => "move tab left/right",
            TabSelect(_) => "go to tab",
            ThreadNext | ThreadPrev => "next/prev thread",
            ScrollUp | ScrollDown => "scroll",
            SidebarDown | SidebarUp => "move selection",
            _ => return None,
        })
    }

    /// After the prefix key, the menu stays open so the key can repeat
    pub fn repeats(self) -> bool {
        matches!(self, ResizeLeft | ResizeDown | ResizeUp | ResizeRight)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for c in Command::ALL {
            assert!(seen.insert(c.id()), "{}", c.id());
            assert_eq!(Command::from_id(c.id()), Some(*c));
        }
        assert_eq!(Command::from_id("nope"), None);
    }
}
