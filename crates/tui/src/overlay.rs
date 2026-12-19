//! Modal popups: composer, fuzzy picker, command palette, rename, confirm, help

use std::path::Path;

use roboport_core::config::{Config, ProjectFolder};
use roboport_proto::text::{DiffLine, clean_text, diff_line_kind};
use roboport_proto::{CommandSpec, Isolation, Review, SavedInfo, ThreadId, ThreadInfo};

use crate::commands::Command;
use crate::textbuf::TextBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Prompt,
    Harness,
    Isolation,
    Dir,
    Name,
}

pub const FIELDS: [Field; 5] = [Field::Prompt, Field::Harness, Field::Isolation, Field::Dir, Field::Name];

pub struct Composer {
    pub field: Field,
    pub prompt: TextBuf,
    pub harnesses: Vec<String>,
    pub harness: usize,
    pub isolation: Isolation,
    pub dir: TextBuf,
    pub name: TextBuf,
    pub error: Option<String>,
    pub projects: Vec<ProjectFolder>,
    /// `[project.NAME]` tables of the config
    pub settings: std::collections::BTreeMap<String, roboport_core::config::ProjectSettings>,
    /// The user typed in the Dir field, so the project list shows
    pub dir_query: bool,
    pub dir_sel: usize,
    /// Project view: the new thread must be in this project
    pub scope: Option<String>,
}

pub const SHELL: &str = "shell";

/// The project group of a folder, as the runner gives it to a thread there
pub fn project_of_dir(dir: &Path) -> String {
    roboport_core::project::project_name(dir).unwrap_or_else(|| roboport_proto::NO_PROJECT.into())
}

impl Composer {
    pub fn new(config: &Config, cwd: &Path) -> Self {
        let mut harnesses: Vec<String> = config.harness.keys().cloned().collect();
        harnesses.push(SHELL.into());
        let harness = harnesses.iter().position(|h| h == "claude").unwrap_or(0);
        Self {
            field: Field::Prompt,
            prompt: TextBuf::new("", true),
            harnesses,
            harness,
            isolation: Isolation::Naked,
            dir: TextBuf::new(&cwd.to_string_lossy(), false),
            name: TextBuf::new("", false),
            error: None,
            projects: config.ui.project_folders(),
            settings: config.project.clone(),
            dir_query: false,
            dir_sel: 0,
            scope: None,
        }
    }

    /// Project view: offer only the project folders of this project
    pub fn with_scope(mut self, scope: Option<String>) -> Self {
        if let Some(p) = &scope {
            self.projects.retain(|f| project_of_dir(&f.path) == *p);
        }
        self.scope = scope;
        self
    }

    /// Project view: the error when the Dir folder is not in the project of the view
    pub fn scope_error(&self) -> Option<String> {
        let p = self.scope.as_deref()?;
        let text = self.dir.text.trim();
        if text.is_empty() {
            return Some(format!("give a folder in project {p}"));
        }
        let dir = roboport_core::config::expand_home(text);
        let q = project_of_dir(&dir);
        (q != p).then(|| format!("folder is in project {q}, not {p}"))
    }

    /// The project settings that apply to a DevVM thread in the Dir folder: (name, summary)
    pub fn project_settings(&self) -> Option<(String, String)> {
        if self.isolation != Isolation::DevVm {
            return None;
        }
        let dir = roboport_core::config::expand_home(self.dir.text.trim());
        let name = roboport_core::project::settings_name(&dir)?;
        let summary = self.settings.get(&name)?.summary();
        Some((name, summary))
    }

    /// Project folders that match the Dir text, best first
    pub fn dir_matches(&self) -> Vec<&ProjectFolder> {
        if !self.dir_query {
            return Vec::new();
        }
        let q = self.dir.text.trim();
        let mut hits: Vec<(i64, &ProjectFolder)> =
            self.projects.iter().filter_map(|p| fuzzy(q, &p.label).map(|s| (s, p))).collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
        hits.into_iter().map(|(_, p)| p).collect()
    }

    /// Put the selected project folder in the Dir field. Returns false when no folder matches
    pub fn accept_dir(&mut self) -> bool {
        let Some(path) = self.dir_matches().get(self.dir_sel).map(|p| p.path.to_string_lossy().into_owned()) else {
            return false;
        };
        self.dir.set(&path);
        self.dir_query = false;
        true
    }

    /// A key typed into the Dir field. The first printable key replaces the default path
    pub fn dir_key(&mut self, k: &crossterm::event::KeyEvent) {
        use crossterm::event::{KeyCode, KeyModifiers};
        let plain_char = matches!(k.code, KeyCode::Char(_)) && !k.modifiers.contains(KeyModifiers::CONTROL);
        if !self.dir_query && plain_char {
            self.dir.set("");
        }
        let before = self.dir.text.clone();
        self.dir.key(k);
        if self.dir.text != before {
            self.dir_query = true;
            self.dir_sel = 0;
        }
    }

    pub fn move_field(&mut self, delta: isize) {
        let i = FIELDS.iter().position(|f| *f == self.field).unwrap() as isize;
        let n = FIELDS.len() as isize;
        self.field = FIELDS[((i + delta).rem_euclid(n)) as usize];
    }

    pub fn cycle(&mut self, delta: isize) {
        match self.field {
            Field::Harness => {
                let n = self.harnesses.len() as isize;
                self.harness = ((self.harness as isize + delta).rem_euclid(n)) as usize;
            }
            Field::Isolation => {
                self.isolation = match self.isolation {
                    Isolation::Naked => Isolation::DevVm,
                    Isolation::DevVm => Isolation::Naked,
                }
            }
            _ => {}
        }
    }

    pub fn command(&self) -> CommandSpec {
        let h = &self.harnesses[self.harness];
        if h == SHELL {
            CommandSpec::Shell
        } else {
            let p = self.prompt.text.trim();
            CommandSpec::Harness { name: h.clone(), prompt: (!p.is_empty()).then(|| p.to_owned()) }
        }
    }

    pub fn active_buf(&mut self) -> Option<&mut TextBuf> {
        match self.field {
            Field::Prompt => Some(&mut self.prompt),
            Field::Dir => Some(&mut self.dir),
            Field::Name => Some(&mut self.name),
            _ => None,
        }
    }
}

pub struct Picker {
    pub query: TextBuf,
    pub selected: usize,
}

impl Picker {
    pub fn new() -> Self {
        Self { query: TextBuf::new("", false), selected: 0 }
    }
}

/// The command palette: a fuzzy list of commands
pub struct Palette {
    pub query: TextBuf,
    pub selected: usize,
}

impl Palette {
    pub fn new() -> Self {
        Self { query: TextBuf::new("", false), selected: 0 }
    }
}

pub fn label(s: &ThreadInfo) -> String {
    match &s.project {
        Some(p) => format!("{p} / {}", s.name),
        None => s.name.clone(),
    }
}

/// Subsequence match score, higher is better. None when not all query chars appear in order
pub fn fuzzy(query: &str, text: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0i64;
    let mut ti = 0;
    let mut last: Option<usize> = None;
    for qc in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let pos = text[ti..].iter().position(|&c| c == qc)? + ti;
        score += match last {
            Some(l) if l + 1 == pos => 10,
            _ => 1,
        };
        if pos == 0 || !text[pos - 1].is_alphanumeric() {
            score += 5;
        }
        last = Some(pos);
        ti = pos + 1;
    }
    Some(score - text.len() as i64 / 10)
}

pub fn filter<'a>(threads: impl Iterator<Item = &'a ThreadInfo>, query: &str) -> Vec<&'a ThreadInfo> {
    let mut v: Vec<(i64, &ThreadInfo)> =
        threads.filter_map(|s| fuzzy(query, &format!("{} {}", label(s), s.title)).map(|sc| (sc, s))).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.last_activity.cmp(&a.1.last_activity)));
    v.into_iter().map(|(_, s)| s).collect()
}

pub enum Overlay {
    Composer(Box<Composer>),
    Picker(Picker),
    Palette(Palette),
    Rename(ThreadId, TextBuf),
    ConfirmKill(ThreadId),
    /// Threads that the last runner saved before it stopped
    Saved(Vec<SavedInfo>),
    /// The key list, scrolled down by this many lines
    Help(u16),
    /// Actions for one UI element, opened with a right click at the given cell
    Menu(Menu),
    /// Diff of a DevVM branch, with the choice to fetch
    Review(Box<ReviewView>),
}

pub struct ReviewView {
    pub thread: ThreadId,
    pub review: Review,
    /// Text lines; the kind gives the color, None is a plain line
    pub lines: Vec<(String, Option<DiffLine>)>,
    pub scroll: usize,
}

impl ReviewView {
    pub fn new(thread: ThreadId, review: Review) -> Self {
        // The runner cleaned the text; clean again, and draw tabs as spaces
        let tidy = |t: &str| clean_text(t.as_bytes()).text.replace('\t', "    ");
        let mut lines: Vec<(String, Option<DiffLine>)> = Vec::new();
        for l in tidy(&review.stat).lines() {
            lines.push((l.to_owned(), None));
        }
        if !lines.is_empty() {
            lines.push((String::new(), None));
        }
        for l in tidy(&review.diff).lines() {
            lines.push((l.to_owned(), Some(diff_line_kind(l))));
        }
        if review.truncated {
            lines.push(("[diff cut at 512 KiB; run git diff in your repo after the fetch to see all]".into(), None));
        }
        if lines.is_empty() {
            lines.push(("no commits on the branch yet".into(), None));
        }
        Self { thread, review, lines, scroll: 0 }
    }

    /// Moves the view; stays inside the text
    pub fn scroll_by(&mut self, delta: isize) {
        let max = self.lines.len().saturating_sub(1) as isize;
        self.scroll = (self.scroll as isize + delta).clamp(0, max) as usize;
    }

    /// The facts line above the text
    pub fn summary(&self) -> String {
        let r = &self.review;
        let unfetched = r.unfetched.map_or("?".to_string(), |n| n.to_string());
        let mut s = format!("{} commits, {unfetched} not fetched", r.commits);
        if r.dirty > 0 {
            s += &format!(", {} files not committed (not fetched)", r.dirty);
        }
        if r.rewritten {
            s += ", history rewritten";
        }
        if r.removed > 0 {
            s += &format!(", {} characters removed", r.removed);
        }
        if r.truncated {
            s += ", diff cut";
        }
        s
    }
}

/// What a menu acts on
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTarget {
    Thread(ThreadId),
    Project(String),
}

pub struct MenuItem {
    pub label: &'static str,
    pub key: char,
    pub action: Command,
}

pub struct Menu {
    pub target: MenuTarget,
    pub at: (u16, u16),
    pub selected: usize,
    pub items: Vec<MenuItem>,
}

impl Menu {
    /// The entry for a key; case is ignored
    pub fn item_for(&self, c: char) -> Option<&MenuItem> {
        self.items.iter().find(|i| i.key.eq_ignore_ascii_case(&c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_order() {
        assert!(fuzzy("rbp", "roboport").is_some());
        assert!(fuzzy("xyz", "roboport").is_none());
        assert!(fuzzy("robo", "roboport").unwrap() > fuzzy("robo", "r o b o").unwrap());
    }

    #[test]
    fn composer_shows_project_settings_for_devvm_only() {
        let cfg = Config::parse("[project.web]\ncpus = 4\n[project.web.network]\npresets = [\"agent\"]\n").unwrap();
        let mut c = Composer::new(&cfg, Path::new("/nonexistent/web"));
        assert!(c.project_settings().is_none());
        c.isolation = Isolation::DevVm;
        let (name, text) = c.project_settings().unwrap();
        assert_eq!(name, "web");
        assert_eq!(text, "presets agent; 4 cpus");
        c.dir.set("/nonexistent/other");
        assert!(c.project_settings().is_none());
    }
}
