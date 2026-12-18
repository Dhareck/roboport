//! Wire protocol between clients (IDE, CLI) and the runner

pub mod agent;
pub mod frame;
pub mod guest;
pub mod image;
pub mod input;
pub mod screen;
pub mod text;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use frame::{FrameDecoder, FrameError, encode};
pub use image::{ImageData, ImageFormat, ImagePlacement};
pub use input::*;
pub use screen::*;

/// Bump on every incompatible change
pub const PROTOCOL_VERSION: u32 = 19;

pub type ThreadId = u64;
pub type TabId = u64;
pub type PaneId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows }
    }

    /// Largest area that the runner accepts. A client could ask for 65535x65535 cells, which is gigabytes
    pub const MAX: Size = Size::new(1000, 500);

    pub fn clamped(self) -> Self {
        Self { cols: self.cols.min(Self::MAX.cols), rows: self.rows.min(Self::MAX.rows) }
    }
}

/// What a connection is allowed to do. Decided by the runner, a client can only lower it
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Profile {
    /// Remote access: no naked threads
    Remote,
    /// Local user on the Unix socket: everything
    Owner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Isolation {
    /// Runs directly on the runner host as the user
    #[default]
    Naked,
    /// Runs in a microVM
    DevVm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandSpec {
    /// The user's login shell
    Shell,
    /// A harness preset from the runner config, with an optional first prompt
    Harness { name: String, prompt: Option<String> },
    /// A raw argv
    Argv(Vec<String>),
    /// A harness preset that continues its last conversation in the folder, without a prompt
    Resume { name: String },
    /// A harness preset that continues one conversation by its id. The runner checks the id
    ResumeId { name: String, id: String },
}

/// A thread that a runner saved before it stopped
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedInfo {
    pub id: u64,
    pub name: String,
    pub cwd: PathBuf,
    pub harness: Option<String>,
    /// A DevVM thread cannot restart; only its branch is left
    pub devvm: bool,
    pub branch: Option<String>,
    /// The harness continues its conversation (false: it starts fresh)
    pub resumes: bool,
}

impl SavedInfo {
    /// What a restore does with the thread
    pub fn mark(&self) -> String {
        match (self.devvm, self.resumes, &self.harness) {
            (true, _, _) => match &self.branch {
                Some(b) => format!("lost (DevVM), branch {b}"),
                None => "lost (DevVM)".into(),
            },
            (false, true, _) => "resumes".into(),
            (false, false, Some(_)) => "fresh start".into(),
            (false, false, None) => "shell".into(),
        }
    }
}

/// A thread that roboport stopped after it was done, and kept a record of
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveInfo {
    pub id: u64,
    pub name: String,
    pub cwd: PathBuf,
    pub harness: Option<String>,
    pub devvm: bool,
    pub branch: Option<String>,
    /// Unix seconds
    pub archived_at: u64,
    /// The record has a conversation id, and the harness can resume it
    pub conversation: bool,
    /// The harness continues the last conversation in the folder
    pub resumes: bool,
    pub done_recap: Option<String>,
    /// Text rows of the last screen. Empty in a list; the answer to `ShowArchive` has them
    pub last_screen: Vec<String>,
}

impl ArchiveInfo {
    /// What a restore does with the thread
    pub fn mark(&self) -> String {
        match (self.devvm, self.conversation, self.resumes, &self.harness) {
            (true, ..) => match &self.branch {
                Some(b) => format!("lost (DevVM), branch {b}"),
                None => "lost (DevVM)".into(),
            },
            (false, true, ..) => "resumes conversation".into(),
            (false, false, true, _) => "resumes last in folder".into(),
            (false, false, false, Some(_)) => "fresh start".into(),
            (false, false, false, None) => "shell".into(),
        }
    }
}

/// `id` first, then all threads that it started, and theirs. `pairs` holds (thread, parent)
pub fn with_helpers(id: ThreadId, pairs: impl IntoIterator<Item = (ThreadId, Option<ThreadId>)>) -> Vec<ThreadId> {
    let pairs: Vec<_> = pairs.into_iter().collect();
    let mut ids = vec![id];
    let mut i = 0;
    while i < ids.len() {
        let parent = ids[i];
        for &(s, p) in &pairs {
            if p == Some(parent) && !ids.contains(&s) {
                ids.push(s);
            }
        }
        i += 1;
    }
    ids
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateThread {
    pub name: Option<String>,
    pub cwd: Option<PathBuf>,
    pub command: CommandSpec,
    pub isolation: Isolation,
    pub size: Size,
    /// The thread to show this one under in the sidebar. Only for the tree: it gives no access
    pub parent: Option<ThreadId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitDir {
    /// New pane to the right
    Horizontal,
    /// New pane below
    Vertical,
}

/// A spinner glyph at the start of an agent title: braille spinners, the Claude stars and half circles
pub fn is_busy_glyph(c: char) -> bool {
    ('\u{2801}'..='\u{28FF}').contains(&c) || "✢✶✻✽◐◓◑◒".contains(c)
}

/// The title without the leading status glyph, or None when the title has no topic
pub fn title_topic(title: &str) -> Option<&str> {
    let t = title.trim_start();
    let t = match t.chars().next() {
        Some(c) if is_busy_glyph(c) || "✳·*".contains(c) => &t[c.len_utf8()..],
        _ => t,
    };
    let t = t.trim();
    (!t.is_empty() && t != "Claude Code").then_some(t)
}

/// Agent state, ordered by urgency (higher wins when aggregated)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum AgentStatus {
    #[default]
    Idle,
    Exited,
    Working,
    /// Needs user input (bell or notification)
    Waiting,
    /// Asks the user a question (AskUserQuestion)
    Question,
    /// Waits for the approval of a plan
    Plan,
    /// Waits for a permission decision
    Permission,
}

impl AgentStatus {
    pub fn is_waiting(self) -> bool {
        matches!(self, Self::Waiting | Self::Question | Self::Plan | Self::Permission)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    Pane(PaneId),
    Split {
        dir: SplitDir,
        /// Share of the first child in permille
        ratio: u16,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInfo {
    pub id: PaneId,
    pub title: String,
    pub status: AgentStatus,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: TabId,
    pub name: String,
    pub layout: Layout,
    pub active_pane: PaneId,
    /// The pane that fills the tab, when zoomed
    pub zoomed: Option<PaneId>,
    pub panes: Vec<PaneInfo>,
}

/// The work of a DevVM thread branch, read from the VM. The runner cleaned all text
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Review {
    pub branch: String,
    /// Short commit ids
    pub base: String,
    pub tip: String,
    pub commits: u32,
    pub unfetched: Option<u32>,
    /// Files in the VM with changes that are not committed
    pub dirty: u32,
    pub stat: String,
    pub diff: String,
    /// The diff is cut at a size limit
    pub truncated: bool,
    /// Characters that the runner removed from the text
    pub removed: u32,
    /// The base commit is not in the history of the tip
    pub rewritten: bool,
}

/// Who marked a thread as done. A mark of the agent is a hint only
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DoneBy {
    User,
    /// roboport, after a fetch that left nothing behind
    Fetch,
    Agent,
}

impl DoneBy {
    /// Only a mark that the user or roboport made can start the archive timer
    pub fn confirmed(self) -> bool {
        self != Self::Agent
    }
}

/// Longest recap text that the runner keeps
pub const MAX_RECAP: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ThreadInfo {
    pub id: ThreadId,
    pub name: String,
    /// Project name, from the git repo of `cwd`
    pub project: Option<String>,
    pub cwd: PathBuf,
    pub isolation: Isolation,
    pub harness: Option<String>,
    pub status: AgentStatus,
    pub title: String,
    /// Unix seconds
    pub created_at: u64,
    pub last_activity: u64,
    pub tabs: Vec<TabInfo>,
    pub active_tab: usize,
    /// The thread that started this one, with the agent API or with `roboport new` in one of its panes
    pub parent: Option<ThreadId>,
    /// DevVM with a repo: commits on the VM branch that the host branch does not have yet.
    /// None means unknown (never 0)
    pub unfetched: Option<u32>,
    /// Branch of a DevVM thread in the host repo; None without a repo
    pub branch: Option<String>,
    /// The thread is done: it goes into the "N more..." line at once
    pub done: Option<DoneBy>,
    /// Text that the agent gave with its done mark
    pub done_recap: Option<String>,
    /// DevVM with a repo: files in the VM with changes that are not committed. None means unknown (never 0)
    pub dirty: Option<u32>,
    /// A thread that is done and would not be archived, with the reason (for the sidebar)
    pub archive_hold: Option<String>,
}

impl ThreadInfo {
    pub fn active_tab(&self) -> Option<&TabInfo> {
        self.tabs.get(self.active_tab)
    }

    /// The project group of the thread: the git repo name, or `~` outside a repo
    pub fn project_key(&self) -> &str {
        self.project.as_deref().unwrap_or(NO_PROJECT)
    }
}

/// The project group of threads outside a git repo
pub const NO_PROJECT: &str = "~";

/// Default colors of the client's real terminal, used to answer color queries from panes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OuterColors {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub palette: [Option<Rgb>; 16],
    /// Size of a cell in pixels, when the real terminal draws kitty images
    pub images: Option<(u16, u16)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello {
        version: u32,
        client: String,
    },
    /// Lower the profile of this connection (sent first by the SSH bridge)
    DeclareProfile(Profile),
    ListThreads,
    /// Receive thread events
    Subscribe,
    CreateThread(CreateThread),
    KillThread {
        id: ThreadId,
        /// Kill all threads that this thread started, and theirs, too
        with_helpers: bool,
    },
    RenameThread {
        id: ThreadId,
        name: String,
    },
    /// Show this thread; the runner then streams screen updates of its active tab
    Attach {
        thread: ThreadId,
        viewport: Size,
    },
    Detach,
    Resize {
        viewport: Size,
    },
    Input {
        pane: PaneId,
        event: InputEvent,
    },
    /// A PNG from the host clipboard for a DevVM pane: the runner puts the file in the VM and pastes its path
    PasteImage {
        pane: PaneId,
        png: Vec<u8>,
    },
    NewTab {
        thread: ThreadId,
        command: Option<CommandSpec>,
    },
    SelectTab {
        thread: ThreadId,
        index: usize,
    },
    /// Move a tab to a new index; the tabs between shift. The active tab stays the same tab
    MoveTab {
        thread: ThreadId,
        from: usize,
        to: usize,
    },
    /// Swap two tabs; the other tabs stay. The active tab stays the same tab
    SwapTabs {
        thread: ThreadId,
        a: usize,
        b: usize,
    },
    Split {
        pane: PaneId,
        dir: SplitDir,
        command: Option<CommandSpec>,
    },
    ClosePane(PaneId),
    FocusPane(PaneId),
    /// Zoom the pane to the full tab, or restore the layout when it is zoomed already
    ToggleZoom(PaneId),
    /// Move the nearest split line of the pane on this axis by `cells`; negative goes left or up
    ResizePane {
        pane: PaneId,
        dir: SplitDir,
        cells: i16,
    },
    /// Move the split line between two panes by `cells`; negative goes left or up
    ResizeSplit {
        first: PaneId,
        second: PaneId,
        cells: i16,
    },
    /// Scrollback in lines, positive goes up into history
    Scroll {
        pane: PaneId,
        delta: i32,
    },
    /// Search the scrollback of the pane; an empty query clears the matches
    Search {
        pane: PaneId,
        query: String,
    },
    /// Go to the next or previous match; the view scrolls to it
    SearchStep {
        pane: PaneId,
        forward: bool,
    },
    /// End the search and go back to the live view
    SearchEnd(PaneId),
    OuterColors(OuterColors),
    /// Text of the active pane of a thread, without attaching
    Capture(ThreadId),
    /// Copy the branch of a DevVM thread into the host repo
    Fetch(ThreadId),
    /// Answer to an approval prompt; owner profile only
    Approve {
        id: u64,
        allow: bool,
    },
    /// Stop the runner and all its threads
    Shutdown,
    Ping,
    /// Ask for the threads that the last runner saved; owner profile only
    ListSaved,
    /// Start saved threads again; an empty list means all that can restart
    RestoreSaved {
        ids: Vec<u64>,
    },
    /// Forget the saved threads
    DismissSaved,
    /// Diff stat and diff of a DevVM thread branch against its base, read from the VM
    Review(ThreadId),
    /// Mark a thread as done, or remove the mark. `hint` is true when an agent in the thread asks:
    /// the mark is then only a hint. `recap` is the text of the agent
    MarkDone {
        thread: ThreadId,
        done: bool,
        hint: bool,
        recap: Option<String>,
    },
    /// The archive records, without the last screens; owner profile only
    ListArchive,
    /// One archive record with its last screen
    ShowArchive(u64),
    /// Start an archived thread again; the answer is `Created`
    RestoreArchive(u64),
    /// Forget an archive record
    RemoveArchive(u64),
    /// Archive a thread now, without a done mark or the timer; owner profile only.
    /// The answer is `Archived` with the id of the record
    ArchiveThread(ThreadId),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    /// Hello and Error stay first and keep their fields, so a client can read them from any runner
    Hello {
        version: u32,
        runner_version: String,
        profile: Profile,
        /// Number of threads the runner has
        threads: u32,
    },
    Error(String),
    Threads(Vec<ThreadInfo>),
    ThreadUpdated(ThreadInfo),
    ThreadRemoved(ThreadId),
    Created(ThreadId),
    PaneUpdate(PaneUpdate),
    /// The attached thread is gone
    Detached,
    Notify {
        thread: ThreadId,
        pane: PaneId,
        title: String,
        body: String,
    },
    /// OSC 52 copy from a pane of the attached thread
    SetClipboard(String),
    /// Answer to Capture: one string per row
    Captured(Vec<String>),
    Fetched(String),
    /// A DevVM asks for more access; sent to subscribed owner clients
    Approval(agent::ApprovalInfo),
    /// The approval is answered or timed out
    ApprovalDone(u64),
    Pong,
    /// Answer to ListSaved, RestoreSaved and DismissSaved
    Saved(Vec<SavedInfo>),
    /// Answer to Review
    Reviewed(Review),
    /// Answer to ListArchive, ShowArchive and RemoveArchive
    Archive(Vec<ArchiveInfo>),
    /// Answer to ArchiveThread: the id of the new record
    Archived(u64),
    /// Pixels of an image that a pane of the attached thread shows
    ImageData(std::sync::Arc<ImageData>),
    /// All image placements of a pane; they replace the ones that the client had
    Placements {
        pane: PaneId,
        list: Vec<ImagePlacement>,
    },
    /// The client can free these images
    ImageDrop(Vec<u32>),
}

#[cfg(test)]
mod done_tests {
    use super::*;

    #[test]
    fn archive_marks() {
        let mut a = ArchiveInfo {
            id: 1,
            name: "a".into(),
            cwd: "/".into(),
            harness: Some("claude".into()),
            devvm: false,
            branch: None,
            archived_at: 0,
            conversation: true,
            resumes: true,
            done_recap: None,
            last_screen: vec![],
        };
        assert_eq!(a.mark(), "resumes conversation");
        a.conversation = false;
        assert_eq!(a.mark(), "resumes last in folder");
        a.resumes = false;
        assert_eq!(a.mark(), "fresh start");
        a.harness = None;
        assert_eq!(a.mark(), "shell");
        a.devvm = true;
        a.branch = Some("roboport/x-1-ab".into());
        assert_eq!(a.mark(), "lost (DevVM), branch roboport/x-1-ab");
    }

    #[test]
    fn only_user_and_fetch_marks_are_confirmed() {
        assert!(DoneBy::User.confirmed() && DoneBy::Fetch.confirmed());
        assert!(!DoneBy::Agent.confirmed());
    }

    #[test]
    fn mark_done_round_trip() {
        let m = ClientMsg::MarkDone { thread: 3, done: true, hint: true, recap: Some("ok".into()) };
        let mut dec = FrameDecoder::new();
        dec.push(&encode(&m));
        assert_eq!(dec.next_msg::<ClientMsg>().unwrap(), Some(m));
    }

    #[test]
    fn archive_thread_round_trip() {
        let m = ClientMsg::ArchiveThread(3);
        let mut dec = FrameDecoder::new();
        dec.push(&encode(&m));
        assert_eq!(dec.next_msg::<ClientMsg>().unwrap(), Some(m));
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    #[test]
    fn with_helpers_walks_all_depths() {
        let pairs = [(1, None), (2, Some(1)), (3, Some(2)), (4, None), (5, Some(1))];
        assert_eq!(with_helpers(1, pairs), [1, 2, 5, 3]);
        assert_eq!(with_helpers(4, pairs), [4]);
        // A cycle cannot happen, but it must not loop
        assert_eq!(with_helpers(7, [(7, Some(8)), (8, Some(7))]), [7, 8]);
    }
}

#[cfg(test)]
mod handshake_tests {
    use super::*;

    /// A client must read the answer to Hello from a runner of any version
    #[test]
    fn handshake_variants_stay_first() {
        let hello =
            encode(&ServerMsg::Hello { version: 9, runner_version: "x".into(), profile: Profile::Owner, threads: 2 });
        // 4 bytes of length, then the variant number and the version
        assert_eq!(&hello[4..6], &[0, 9]);
        let err = encode(&ServerMsg::Error("e".into()));
        assert_eq!(&err[4..], &[1, 1, b'e']);
        let client = encode(&ClientMsg::Hello { version: 9, client: "c".into() });
        assert_eq!(&client[4..6], &[0, 9]);
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn topic() {
        assert_eq!(title_topic("✳ set-thread-name"), Some("set-thread-name"));
        assert_eq!(title_topic("⠂ Fixing tests"), Some("Fixing tests"));
        assert_eq!(title_topic("◐ Slow counting"), Some("Slow counting"));
        assert_eq!(title_topic("✳ Claude Code"), None);
        assert_eq!(title_topic("  "), None);
        assert_eq!(title_topic("vim"), Some("vim"));
    }
}
