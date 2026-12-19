//! TOML config at `~/.config/roboport/config.toml`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub ui: Ui,
    pub runner: Runner,
    pub harness: BTreeMap<String, Harness>,
    pub devvm: DevVm,
    /// DevVM settings per project, from `[project.NAME]`; only this file can set them
    pub project: BTreeMap<String, ProjectSettings>,
    /// Key bindings of the IDE, in vim notation
    pub keys: Keys,
}

/// `[keys]`: key -> command id, or "none" to remove a default binding
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Keys {
    /// `[keys.sidebar]`: keys while the sidebar has focus, like "r" = "thread.rename"
    pub sidebar: BTreeMap<String, String>,
    /// Direct keys like "<a-h>", and keys after the prefix like "<prefix>v"
    #[serde(flatten)]
    pub main: BTreeMap<String, String>,
}

/// DevVM settings of one project. A setting that is not set keeps the `[devvm]` value
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectSettings {
    pub network: ProjectNetwork,
    /// Replaces `devvm.secret_env` as a whole
    pub secret_env: Option<BTreeMap<String, String>>,
    pub setup: Option<String>,
    pub cpus: Option<u8>,
    pub memory_mb: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectNetwork {
    pub presets: Option<Vec<String>>,
    pub allow: Option<Vec<String>>,
    pub ports: Option<Vec<u16>>,
}

impl ProjectSettings {
    /// Short text for the composer: the settings that this table changes
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(p) = &self.network.presets {
            parts.push(format!("presets {}", if p.is_empty() { "none".into() } else { p.join(",") }));
        }
        if let Some(a) = &self.network.allow {
            parts.push(format!("{} extra domains", a.len()));
        }
        if let Some(p) = &self.network.ports {
            parts.push(format!("ports {}", p.iter().map(u16::to_string).collect::<Vec<_>>().join(",")));
        }
        if let Some(s) = &self.secret_env {
            parts.push(format!("{} secrets", s.len()));
        }
        if self.setup.is_some() {
            parts.push("own setup".into());
        }
        if let Some(c) = self.cpus {
            parts.push(format!("{c} cpus"));
        }
        if let Some(m) = self.memory_mb {
            parts.push(format!("{m} MiB"));
        }
        if parts.is_empty() { "no changes".into() } else { parts.join("; ") }
    }

    fn check(&self, name: &str) -> Result<()> {
        let net = &self.network;
        for p in net.presets.iter().flatten() {
            if !crate::policy::PRESETS.contains(&p.as_str()) {
                anyhow::bail!("project.{name}: unknown network preset {p:?}");
            }
        }
        for d in net.allow.iter().flatten() {
            if !crate::policy::valid_domain_pattern(d.trim().trim_end_matches('.')) {
                anyhow::bail!("project.{name}: invalid domain {d:?}");
            }
        }
        if self.cpus == Some(0) {
            anyhow::bail!("project.{name}: cpus must be at least 1");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DevVm {
    /// OCI image for the VM root filesystem
    pub base_image: String,
    /// Shell script run as root once per image build, with network
    pub setup: String,
    pub cpus: u8,
    pub memory_mb: u32,
    pub disk_gb: u32,
    pub vmm_image: String,
    pub guest_image: String,
    pub network: Network,
    /// Env var in the VM -> name of a secret from `roboport secret set`
    pub secret_env: BTreeMap<String, String>,
    /// Files and dirs under the host home, copied into the VM home (one way)
    pub sync: Vec<String>,
    /// Secret with a GitHub token; the VM gets a fake one that the proxy swaps
    pub github_secret: String,
    /// Allow OSC 52 clipboard writes from DevVM threads, so copy in the VM reaches your clipboard
    pub clipboard_write: bool,
}

/// Egress from DevVMs: default deny, only these domains
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Named domain lists: "agent", "github", "registries", "full" (any public host)
    pub presets: Vec<String>,
    /// Extra domains; "*.example.com" also allows subdomains
    pub allow: Vec<String>,
    pub ports: Vec<u16>,
}

impl Default for Network {
    fn default() -> Self {
        Self { presets: vec!["agent".into(), "github".into()], allow: Vec::new(), ports: vec![443, 80] }
    }
}

pub const DEFAULT_DEVVM_SETUP: &str = r#"apk add --no-cache bash curl git ripgrep libgcc libstdc++ ca-certificates openssh-client tzdata jq coreutils ncurses
su agent -s /bin/sh -c 'curl -fsSL https://claude.ai/install.sh | bash'
"#;

impl Default for DevVm {
    fn default() -> Self {
        Self {
            base_image: "docker.io/library/alpine:3".into(),
            setup: DEFAULT_DEVVM_SETUP.into(),
            cpus: 2,
            memory_mb: 2048,
            disk_gb: 8,
            vmm_image: "localhost/roboport-vmm:dev".into(),
            guest_image: "localhost/roboport-guest:dev".into(),
            network: Network::default(),
            secret_env: [("CLAUDE_CODE_OAUTH_TOKEN".to_string(), "claude".to_string())].into(),
            sync: [
                ".claude/settings.json",
                ".claude/CLAUDE.md",
                ".claude/agents",
                ".claude/skills",
                ".claude/commands",
                ".claude/themes",
                ".pi/agent/settings.json",
                ".pi/agent/keybindings.json",
                ".pi/agent/AGENTS.md",
                ".pi/agent/skills",
                ".pi/agent/extensions",
                ".pi/agent/prompts",
                ".pi/agent/themes",
                ".bashrc",
                ".inputrc",
            ]
            .map(String::from)
            .to_vec(),
            github_secret: "github".into(),
            clipboard_write: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ui {
    /// Prefix key in vim notation, e.g. "<c-space>", "<c-b>"
    pub prefix: String,
    pub sidebar: bool,
    pub sidebar_width: u16,
    /// Where the tab bar shows: above or below the panes
    pub tabbar_position: TabbarPosition,
    /// Threads idle for longer than this many seconds collapse under "N more..."
    pub collapse_idle_after: u64,
    /// Desktop notifications when an agent waits for input
    pub notifications: bool,
    pub mouse: bool,
    /// Set the title of the outer terminal to the waiting count and the pane title
    pub set_title: bool,
    /// Folders that hold projects; their subfolders show in the composer Dir list
    pub project_dirs: Vec<String>,
    /// A built-in theme name
    pub theme: String,
    /// Colors that replace single colors of the theme, like `accent = "#cba6f7"`
    pub colors: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TabbarPosition {
    #[default]
    Top,
    Bottom,
}

/// One project folder for the composer: `dev/roboport` and its full path
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectFolder {
    pub label: String,
    pub path: PathBuf,
}

/// `~` and `~/x` to the home folder
pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            PathBuf::from(home).join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    }
}

impl Ui {
    /// The visible subfolders of each project dir, sorted by label
    pub fn project_folders(&self) -> Vec<ProjectFolder> {
        let mut out = Vec::new();
        for root in &self.project_dirs {
            let root = expand_home(root);
            let Ok(entries) = std::fs::read_dir(&root) else { continue };
            let root_name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !e.path().is_dir() {
                    continue;
                }
                out.push(ProjectFolder { label: format!("{root_name}/{name}"), path: e.path() });
            }
        }
        out.sort_by(|a, b| a.label.cmp(&b.label));
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Runner {
    /// Default: $SHELL
    pub shell: Option<String>,
    pub scrollback: usize,
    /// Keep panes of non-shell commands open after the command exits
    pub keep_exited: bool,
    /// Allow OSC 52 clipboard writes from naked threads
    pub clipboard_write: bool,
    /// Seconds after which roboport stops a thread that you marked as done, and keeps a record. 0: never
    pub archive_after: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    pub command: Vec<String>,
    /// Append the first prompt as the last argument
    #[serde(default = "yes")]
    pub prompt_arg: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Status hooks that roboport adds when it starts the program
    #[serde(default)]
    pub hooks: Option<Hooks>,
    /// Old name of `hooks = "claude"`
    #[serde(default, skip_serializing_if = "is_false")]
    pub claude_hooks: bool,
    /// Extra arguments that continue the last conversation in the folder; empty starts fresh
    #[serde(default)]
    pub continue_args: Vec<String>,
    /// Extra arguments that continue one conversation; `{id}` is the conversation id. Empty: not possible
    #[serde(default)]
    pub resume_args: Vec<String>,
}

fn yes() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Hooks {
    /// Claude Code hooks: questions, plans, permission prompts and the conversation id
    Claude,
    /// A pi extension that reports the session id; pi reports its state with OSC 7501
    Pi,
}

impl Harness {
    pub fn hooks(&self) -> Option<Hooks> {
        self.hooks.or(self.claude_hooks.then_some(Hooks::Claude))
    }
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            prefix: "<c-space>".into(),
            sidebar: true,
            sidebar_width: 30,
            tabbar_position: TabbarPosition::Top,
            collapse_idle_after: 3600,
            notifications: true,
            project_dirs: Vec::new(),
            theme: "terminal".into(),
            colors: BTreeMap::new(),
            mouse: true,
            set_title: true,
        }
    }
}

impl Default for Runner {
    fn default() -> Self {
        Self { shell: None, scrollback: 10_000, keep_exited: true, clipboard_write: true, archive_after: 86_400 }
    }
}

impl Default for Config {
    fn default() -> Self {
        let mut harness = BTreeMap::new();
        harness.insert(
            "claude".into(),
            Harness {
                command: vec!["claude".into()],
                prompt_arg: true,
                env: BTreeMap::new(),
                hooks: Some(Hooks::Claude),
                claude_hooks: false,
                continue_args: vec!["--continue".into()],
                resume_args: vec!["--resume".into(), "{id}".into()],
            },
        );
        harness.insert(
            "pi".into(),
            Harness {
                command: vec!["pi".into()],
                prompt_arg: true,
                // pi reports its state with OSC 7501 also when it cannot see the reply to its query
                env: BTreeMap::from([("PI_PROGRAM_STATUS".into(), "1".into())]),
                hooks: Some(Hooks::Pi),
                claude_hooks: false,
                continue_args: vec!["--continue".into()],
                resume_args: vec!["--session".into(), "{id}".into()],
            },
        );
        Self {
            ui: Ui::default(),
            runner: Runner::default(),
            harness,
            devvm: DevVm::default(),
            project: BTreeMap::new(),
            keys: Keys::default(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        Self::load_from(&crate::paths::config_file())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        Self::parse(&text).with_context(|| format!("parse {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let mut cfg: Config = toml::from_str(text)?;
        // Built-in harnesses stay available unless the user overrides them
        for (name, h) in Config::default().harness {
            cfg.harness.entry(name).or_insert(h);
        }
        for (name, p) in &cfg.project {
            p.check(name)?;
        }
        Ok(cfg)
    }

    /// DevVM settings for a project: `[devvm]`, then the `[project.NAME]` table.
    /// A project setting replaces the whole `[devvm]` setting with the same name
    pub fn devvm_for(&self, project: Option<&str>) -> DevVm {
        let mut d = self.devvm.clone();
        let Some(p) = project.and_then(|n| self.project.get(n)) else { return d };
        if let Some(v) = &p.network.presets {
            d.network.presets = v.clone();
        }
        if let Some(v) = &p.network.allow {
            d.network.allow = v.clone();
        }
        if let Some(v) = &p.network.ports {
            d.network.ports = v.clone();
        }
        if let Some(v) = &p.secret_env {
            d.secret_env = v.clone();
        }
        if let Some(v) = &p.setup {
            d.setup = v.clone();
        }
        if let Some(v) = p.cpus {
            d.cpus = v;
        }
        if let Some(v) = p.memory_mb {
            d.memory_mb = v;
        }
        d
    }

    pub fn shell(&self) -> String {
        self.runner.shell.clone().or_else(|| std::env::var("SHELL").ok()).unwrap_or_else(|| "/bin/sh".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_has_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.ui.prefix, "<c-space>");
        assert!(c.harness.contains_key("claude"));
        assert!(c.ui.set_title);
    }

    #[test]
    fn set_title_can_be_turned_off() {
        let c = Config::parse("[ui]\nset_title = false\n").unwrap();
        assert!(!c.ui.set_title);
    }

    #[test]
    fn tabbar_position_is_top_or_bottom() {
        assert_eq!(Config::parse("").unwrap().ui.tabbar_position, TabbarPosition::Top);
        let c = Config::parse("[ui]\ntabbar_position = \"bottom\"\n").unwrap();
        assert_eq!(c.ui.tabbar_position, TabbarPosition::Bottom);
        assert!(Config::parse("[ui]\ntabbar_position = \"left\"\n").is_err());
    }

    #[test]
    fn claude_continues_and_other_harnesses_start_fresh() {
        let c = Config::default();
        assert_eq!(c.harness["claude"].continue_args, ["--continue"]);
        let c: Config = toml::from_str("[harness.qwen]\ncommand = [\"qwen\"]\n").unwrap();
        assert!(c.harness["qwen"].continue_args.is_empty());
        assert!(c.harness["qwen"].resume_args.is_empty());
        assert_eq!(Config::default().harness["claude"].resume_args, ["--resume", "{id}"]);
    }

    #[test]
    fn pi_is_built_in() {
        let c = Config::parse("").unwrap();
        let pi = &c.harness["pi"];
        assert_eq!(pi.hooks(), Some(Hooks::Pi));
        assert_eq!(pi.env["PI_PROGRAM_STATUS"], "1");
        assert_eq!(pi.resume_args, ["--session", "{id}"]);
        assert_eq!(c.harness["claude"].hooks(), Some(Hooks::Claude));
    }

    #[test]
    fn hooks_key_and_old_claude_hooks_name() {
        let c = Config::parse("[harness.a]\ncommand = [\"a\"]\nclaude_hooks = true\n").unwrap();
        assert_eq!(c.harness["a"].hooks(), Some(Hooks::Claude));
        let c = Config::parse("[harness.a]\ncommand = [\"a\"]\nhooks = \"pi\"\n").unwrap();
        assert_eq!(c.harness["a"].hooks(), Some(Hooks::Pi));
        let c = Config::parse("[harness.a]\ncommand = [\"a\"]\n").unwrap();
        assert_eq!(c.harness["a"].hooks(), None);
        assert!(Config::parse("[harness.a]\ncommand = [\"a\"]\nhooks = \"x\"\n").is_err());
        // A user `[harness.claude]` without hooks has none
        let c = Config::parse("[harness.claude]\ncommand = [\"claude\"]\n").unwrap();
        assert_eq!(c.harness["claude"].hooks(), None);
    }

    #[test]
    fn user_harness_merges_with_builtins() {
        let c = Config::parse(
            r#"
            [ui]
            prefix = "<c-b>"
            [harness.qwen]
            command = ["qwen-code"]
            env = { FOO = "1" }
            "#,
        )
        .unwrap();
        assert_eq!(c.ui.prefix, "<c-b>");
        assert!(c.harness.contains_key("claude"));
        assert_eq!(c.harness["qwen"].env["FOO"], "1");
        assert!(c.harness["qwen"].prompt_arg);
    }

    #[test]
    fn keys_table_has_a_sidebar_table() {
        let c = Config::parse("[keys]\n\"<prefix>v\" = \"pane.zoom\"\n[keys.sidebar]\nr = \"none\"\n").unwrap();
        assert_eq!(c.keys.main["<prefix>v"], "pane.zoom");
        assert_eq!(c.keys.sidebar["r"], "none");
        assert!(!c.keys.main.contains_key("sidebar"));
    }

    #[test]
    fn archive_after_is_one_day_by_default() {
        assert_eq!(Config::default().runner.archive_after, 86_400);
        assert_eq!(Config::parse("[runner]\narchive_after = 0").unwrap().runner.archive_after, 0);
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(Config::parse("[ui]\nprefixx = 1").is_err());
    }

    const TWO_PROJECTS: &str = r#"
        [devvm.network]
        presets = ["agent", "github"]
        [project.web]
        cpus = 4
        [project.web.network]
        presets = ["agent", "github", "registries"]
        allow = ["*.example.com"]
        [project.docs]
        secret_env = {}
        [project.docs.network]
        presets = ["agent"]
        ports = [443]
    "#;

    #[test]
    fn project_overrides_only_what_it_sets() {
        let c = Config::parse(TWO_PROJECTS).unwrap();
        let web = c.devvm_for(Some("web"));
        assert_eq!(web.cpus, 4);
        assert_eq!(web.memory_mb, 2048);
        assert_eq!(web.network.presets, ["agent", "github", "registries"]);
        assert_eq!(web.network.allow, ["*.example.com"]);
        assert_eq!(web.network.ports, [443, 80]);
        assert_eq!(web.secret_env, c.devvm.secret_env);
    }

    #[test]
    fn two_projects_get_different_allowlists() {
        let c = Config::parse(TWO_PROJECTS).unwrap();
        let (web, docs, other) = (c.devvm_for(Some("web")), c.devvm_for(Some("docs")), c.devvm_for(Some("other")));
        assert_ne!(web.network, docs.network);
        assert_eq!(docs.network.presets, ["agent"]);
        assert_eq!(docs.network.ports, [443]);
        assert!(docs.secret_env.is_empty());
        assert_eq!(other, c.devvm);
        assert_eq!(c.devvm_for(None), c.devvm);
    }

    #[test]
    fn project_name_must_match_exactly() {
        let c = Config::parse(TWO_PROJECTS).unwrap();
        assert_eq!(c.devvm_for(Some("Web")), c.devvm);
        assert_eq!(c.devvm_for(Some("web-app")), c.devvm);
    }

    #[test]
    fn project_unknown_keys_are_errors() {
        assert!(Config::parse("[project.a]\ncpu = 4").is_err());
        assert!(Config::parse("[project.a.network]\npreset = []").is_err());
        let e = Config::parse("[project.a]\ncpus = 0").unwrap_err().to_string();
        assert!(e.contains("project.a"), "{e}");
        let e = Config::parse("[project.a.network]\npresets = [\"all\"]").unwrap_err().to_string();
        assert!(e.contains("unknown network preset"), "{e}");
        assert!(Config::parse("[project.a.network]\nallow = [\"localhost\"]").is_err());
    }
}
