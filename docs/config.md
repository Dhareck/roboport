# Configuration
roboport reads `~/.config/roboport/config.toml`.
The file is optional; every setting has a default.
An unknown setting is an error, so a typing mistake does not go unseen.
The runner reads the file at its start, so run `roboport runner stop` after a change.

## Full example with the defaults
```toml
[ui]
prefix = "<c-space>"
sidebar = true
sidebar_width = 30
tabbar_position = "top"
collapse_idle_after = 3600
notifications = true
mouse = true
set_title = true
project_dirs = ["~/dev", "~/docs"]
theme = "terminal"

[runner]
# shell = "/usr/bin/zsh"
scrollback = 10000
keep_exited = true
clipboard_write = true
archive_after = 86400

[harness.claude]
command = ["claude"]
prompt_arg = true
hooks = "claude"
continue_args = ["--continue"]
resume_args = ["--resume", "{id}"]

[harness.pi]
command = ["pi"]
prompt_arg = true
env = { PI_PROGRAM_STATUS = "1" }
hooks = "pi"
continue_args = ["--continue"]
resume_args = ["--session", "{id}"]

[devvm]
base_image = "docker.io/library/alpine:3"
setup = """
apk add --no-cache bash curl git ripgrep libgcc libstdc++ ca-certificates openssh-client tzdata jq coreutils ncurses
su agent -s /bin/sh -c 'curl -fsSL https://claude.ai/install.sh | bash'
"""
cpus = 2
memory_mb = 2048
disk_gb = 8
vmm_image = "localhost/roboport-vmm:dev"
guest_image = "localhost/roboport-guest:dev"
sync = [".claude/settings.json", ".claude/CLAUDE.md", ".claude/agents", ".claude/skills", ".claude/commands", ".claude/themes", ".pi/agent/settings.json", ".pi/agent/keybindings.json", ".pi/agent/AGENTS.md", ".pi/agent/skills", ".pi/agent/extensions", ".pi/agent/prompts", ".pi/agent/themes", ".bashrc", ".inputrc"]
github_secret = "github"
clipboard_write = true

[devvm.network]
presets = ["agent", "github"]
allow = []
ports = [443, 80]

[devvm.secret_env]
CLAUDE_CODE_OAUTH_TOKEN = "claude"
```

## [ui]
| Setting | Default | Meaning |
|---|---|---|
| `prefix` | `"<c-space>"` | the prefix key in vim notation (see [Key notation](#key-notation)), for example `"<c-b>"` or `"<c-a>"` |
| `sidebar` | `true` | show the sidebar when the IDE opens |
| `sidebar_width` | `30` | the default sidebar width in columns; a width that you set with the mouse is kept in `ui.toml` and replaces it |
| `tabbar_position` | `"top"` | where the tab bar shows: `"top"` (above the panes) or `"bottom"` (below the panes) |
| `collapse_idle_after` | `3600` | seconds of no activity before an idle thread goes into "N more..." |
| `notifications` | `true` | send desktop notifications with `notify-send`, from the IDE or, with no IDE open, from the runner |
| `mouse` | `true` | use the mouse in the IDE; this also keeps the tab bar row with its buttons at all times, also with 1 tab |
| `set_title` | `true` | set the title of the terminal window or tab; see [Terminal title](ide.md#terminal-title) |
| `project_dirs` | `[]` | folders that hold your projects; the composer Dir field finds their subfolders |
| `theme` | `"terminal"` | the colors of the IDE; see [Themes](#themes) |

## [keys]
The `[keys]` table changes the keys of the IDE.
Each line binds one key to one command.
The command names are in [The IDE](ide.md#commands-after-the-prefix-key), and the command palette shows them too.

```toml
[keys]
"<prefix>y" = "pane.zoom"         # the prefix key, then y
"<a-z>" = "pane.split_down"       # alt+z, a direct key with no prefix
"<prefix>x" = "none"              # remove a default key

[keys.sidebar]
"R" = "thread.archive"            # shift+r while the sidebar has focus
```

| Key | Where it works |
|---|---|
| `"<prefix>KEY"` in `[keys]` | after the prefix key |
| `"KEY"` in `[keys]` | everywhere, with no prefix; the key does not go to the program in the pane |
| `"KEY"` in `[keys.sidebar]` | while the sidebar has focus |

- A line replaces the default command of the same key; the other keys of that command stay
- `"none"` removes the key
- An unknown command or a key that is not correct stops the IDE with an error that names the key
- A direct key takes the key from the programs in the panes, so use keys that your programs do not need
- The prefix key itself is `prefix` in [ui]; push it 2 times to send it to the program in the pane

### Key notation
Keys use the vim notation.
The IDE shows the keys in the same notation, in the menus, the help and the command palette.

| Write | Key |
|---|---|
| `a` | the `a` key |
| `A` | `shift+a`: a capital letter is the shifted key |
| `<c-a>` | `ctrl+a` |
| `<a-a>` or `<m-a>` | `alt+a` |
| `<s-tab>` | `shift+tab` |
| `<c-a-x>` | `ctrl+alt+x`: modifiers go one after the other |
| `<a-H>` | `alt+shift+h` |
| `<d-a>` | `super+a` |
| `<prefix>` | the prefix key; only at the start of a key in `[keys]` |

Key names go between `<` and `>`; case is not important in a name:

| Name | Key |
|---|---|
| `<space>` | space |
| `<cr>`, `<enter>` or `<return>` | enter |
| `<esc>` | escape |
| `<tab>` | tab |
| `<bs>` | backspace |
| `<del>`, `<insert>` | delete, insert |
| `<up>`, `<down>`, `<left>`, `<right>` | the arrow keys |
| `<home>`, `<end>`, `<pageup>`, `<pagedown>` | the movement keys |
| `<f1>` to `<f24>` | the function keys |
| `<lt>`, `<gt>`, `<bar>`, `<bslash>`, `<minus>` | `<`, `>`, `\|`, `\`, `-` |

## Themes
The theme sets the colors of the IDE: the sidebar, the tab bar, the popups and the status icons.
The theme does not change the colors of the programs in the panes.

Built-in themes:
- `terminal` (default): the colors of your terminal palette, so the IDE follows your terminal theme
- `catppuccin-mocha`
- `catppuccin-latte`
- `gruvbox-dark`
- `tokyo-night`
- `nord`
- `dracula`
- `rose-pine`
- `solarized-dark`

To change single colors, add a `[ui.colors]` table.
The table changes only the colors that you write, and the theme gives the other colors:

```toml
[ui]
theme = "nord"

[ui.colors]
accent = "#ff8800"
dim = "bright-black"
working = "6"
```

A color is one of these values:
- `"#rrggbb"`, for example `"#cba6f7"`
- a palette number from 0 to 255, for example `"208"`
- a name: `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan` or `white`, or a name with `bright-` at the start, for example `bright-blue`
- `"default"`: the default color of your terminal

| Color | Use |
|---|---|
| `accent` | focus, the active tab, the thread on screen, the body of the hub on the start screen |
| `dim` | secondary text and lines, the plating of the hub on the start screen |
| `on_accent` | text on an accent background |
| `selection_bg`, `selection_fg` | the cursor row in lists |
| `popup_bg` | list rows in popups |
| `working` | the spinner of a working thread, the core and the lights of the hub on the start screen |
| `waiting` | a thread that waits for input, with no known reason |
| `question` | the agent asks a question |
| `attention` | the agent waits for a permission decision or a plan approval; the pads of the hub on the start screen |
| `ok`, `error` | a program that stopped with exit code 0, or with an error; on the start screen, `ok` is the color of the crates and of the cargo lights, and `error` is the color of the beacon |
| `done` | the icon of a thread that is marked as done |
| `project` | project names in the sidebar, the title on the start screen |
| `key` | key hints and buttons, the drones on the start screen |
| `message` | messages in the footer and the search prompt |

The IDE does not start if the theme name or a color is not valid, and shows the reason.

## [runner]
| Setting | Default | Meaning |
|---|---|---|
| `shell` | `$SHELL` | the shell for new shell panes in naked threads |
| `scrollback` | `10000` | lines of history for each pane |
| `keep_exited` | `true` | keep a pane open after its program stops, so you can read the output; shells always close |
| `clipboard_write` | `true` | let programs in naked threads copy text to your clipboard (OSC 52) |
| `archive_after` | `86400` | seconds after which roboport stops a thread that you marked as done, and keeps a record; `0` turns the archive off; see [Done threads and the archive](ide.md#done-threads-and-the-archive) |

Programs in DevVM threads can never write to your clipboard.

## [harness.NAME]
A harness is an agent program that roboport can start.
roboport has the `claude` and `pi` harnesses by default.
Add your own harness, for example:

```toml
[harness.aider]
command = ["aider", "--no-auto-commits"]
prompt_arg = false
env = { AIDER_DARK_MODE = "1" }
```

| Setting | Default | Meaning |
|---|---|---|
| `command` | (required) | the program and its arguments |
| `prompt_arg` | `true` | add the first prompt as the last argument |
| `env` | `{}` | extra environment variables |
| `hooks` | none (`"claude"` for `claude`, `"pi"` for `pi`) | status hooks that roboport adds when it starts the program: `"claude"` or `"pi"`; see below |
| `claude_hooks` | `false` | the old name of `hooks = "claude"`; `hooks` wins when you set both |
| `continue_args` | `[]` (`["--continue"]` for `claude` and `pi`) | arguments that continue the last conversation; roboport adds them when it restores a saved thread |
| `resume_args` | `[]` (`["--resume", "{id}"]` for `claude`, `["--session", "{id}"]` for `pi`) | arguments that continue one conversation; roboport puts the conversation id in place of `{id}`. roboport uses them when it knows the id, and uses `continue_args` when it does not |

roboport starts the program from your `PATH`.
A shell function or an alias with the same name is not used.

### Claude hooks
With `hooks = "claude"`, roboport starts the program as `claude --settings '<hooks>'`.
The `--settings` flag applies to that one process only, so roboport does not change your Claude settings files.
Each hook only writes a status code to the pane terminal, and makes no permission decision.
Two of the hooks (`SessionStart` and `UserPromptSubmit`) also write the id of the conversation, so that roboport can restore the exact conversation of a thread.
A harness with no hooks has no id, so a restore uses `continue_args`.

### pi hooks
pi tells roboport its state itself, with the Program Status Protocol (OSC 7501):
- working, done and idle
- blocked, with the reason: a permission decision, a question or a login
- an error

The pane answers the protocol query of pi, so pi sends its state.
The `PI_PROGRAM_STATUS = "1"` variable makes pi send its state also when it cannot see the answer.
pi has no plan mode, so a pi thread never shows the plan icon.

OSC 7501 does not tell roboport the id of the pi session.
With `hooks = "pi"`, roboport adds a small pi extension: `pi -e <file>`.
The extension writes only the session id to the pane, so that roboport can restore the exact session of a thread with `pi --session <id>`.
roboport writes the file to `~/.cache/roboport/pi/roboport.js` (or `$XDG_CACHE_HOME/roboport/pi/roboport.js`) when the thread starts, on the host or in the VM.
Your own pi extensions continue to load.

Any program can send OSC 7501, also a program that is not a harness; see [Status icons](ide.md#status-icons).

Use a harness with `roboport new -H aider`, or select the harness in the composer.

## [devvm]
| Setting | Default | Meaning |
|---|---|---|
| `base_image` | `"docker.io/library/alpine:3"` | the OCI image for the VM disk |
| `setup` | install tools and Claude Code | a shell script that runs as root, once, when roboport builds the image |
| `cpus` | `2` | CPUs of each VM |
| `memory_mb` | `2048` | maximum memory of each VM in MiB; the VM gives freed memory back to the host |
| `disk_gb` | `8` | disk size of each VM in GiB; the disk uses only the space of its files |
| `vmm_image` | `"localhost/roboport-vmm:dev"` | the podman image with Cloud Hypervisor and the kernel |
| `guest_image` | `"localhost/roboport-guest:dev"` | the podman image with the guest agent |
| `sync` | see the example | files and folders under your home that roboport copies into the VM |
| `github_secret` | `"github"` | the secret with your GitHub token |
| `clipboard_write` | `true` | let programs in DevVM threads copy text to your clipboard (OSC 52) |

A change to `base_image`, `setup` or `disk_gb` makes roboport build a new image on the next DevVM start.
A different base image must have `sh`, `git` and a CA bundle.
The base image must also keep user id 1000 free for roboport.

## [devvm.network]
| Setting | Default | Meaning |
|---|---|---|
| `presets` | `["agent", "github"]` | named domain lists: `agent`, `github`, `registries`, `full`, `none` |
| `allow` | `[]` | extra domains; `"*.example.com"` allows all subdomains of `example.com` |
| `ports` | `[443, 80]` | the ports that the VM can use |

See [DevVM threads](devvm.md#network) for the domains of each preset.

## [devvm.secret_env]
Each line maps an environment variable in the VM to a secret from `roboport secret set`.

```toml
[devvm.secret_env]
CLAUDE_CODE_OAUTH_TOKEN = "claude"
OPENAI_API_KEY = "openai"
```

If you did not set the secret, the VM starts without the variable, and the pane shows a note.

## [project.NAME]
A project table sets DevVM settings for one project.
It lets two projects have different network allowlists, secrets, setup scripts and VM sizes, with no flags.

```toml
[project.web]
cpus = 4
memory_mb = 4096
setup = "apk add --no-cache bash curl git nodejs npm"

[project.web.network]
presets = ["agent", "github", "registries"]
allow = ["*.example.com"]

[project.docs.network]
presets = ["agent"]
ports = [443]

[project.docs]
secret_env = {}
```

### Which table applies
- NAME is the folder name of the git repository root of the thread folder
  - Example: the thread folder is `~/dev/web/src`, the repo root is `~/dev/web`, so NAME is `web`
- If the thread folder is not in a git repository, NAME is the name of the thread folder itself
- The match is exact and case-sensitive
- Two repositories with the same folder name use the same table
- If no table has the name, the thread uses the `[devvm]` settings only
- A name with a dot or a space needs quotes: `[project."my.app"]`

### Settings
| Setting | Meaning |
|---|---|
| `network.presets` | replaces `devvm.network.presets` |
| `network.allow` | replaces `devvm.network.allow` |
| `network.ports` | replaces `devvm.network.ports` |
| `secret_env` | replaces all of `devvm.secret_env`; `{}` gives the VM no secrets |
| `setup` | replaces `devvm.setup`; the project gets its own VM image |
| `cpus` | replaces `devvm.cpus` |
| `memory_mb` | replaces `devvm.memory_mb` |

- A setting that you do not write keeps the `[devvm]` value
- A setting replaces the whole `[devvm]` value; it does not add to it
  - To keep the default domains and add one, write all presets and the domain in the project table
- An unknown key, an unknown preset, an invalid domain or `cpus = 0` is an error, and the runner does not start

### Order of settings
Each setting comes from the first place in this list that sets it:

1. An explicit choice for one thread: a flag or a composer choice
2. The `[project.NAME]` table
3. The `[devvm]` table
4. The built-in default

```mermaid
flowchart LR
    d["built-in default"] --> g["[devvm]"] --> p["[project.NAME]"] --> f["flag or composer choice"]
```

DevVM threads have no flag for network or secrets today, so the project table is the most specific source for them.
Helper threads that a DevVM agent starts use the access of their parent as the default, and need approval for more.

### Security
- roboport reads project tables only from `~/.config/roboport/config.toml`
- A file in a repository can never set them, so a repository cannot widen its own access
- A remote client can use a project only if the project has no more access than `[devvm]` gives
  - Otherwise the runner refuses to create the thread, and says which access is too wide
  - A project with less access always works

The composer shows the project table that applies when Isolation is `devvm`.
The config is read at the start, so run `roboport runner stop` after a change.

## Files and folders that roboport uses
| Path | Contents |
|---|---|
| `~/.config/roboport/config.toml` | this configuration |
| `$XDG_RUNTIME_DIR/roboport/` | the runner socket and lock file (mode 0700) |
| `~/.local/state/roboport/runner.log` | the runner log, with the network decisions |
| `~/.local/state/roboport/vms/` | the disks and sockets of running VMs |
| `~/.local/share/roboport/images/` | the cached VM disk images |
| `~/.local/share/roboport/secrets/` | the encrypted secrets |

The XDG variables change these paths, as usual.
`ROBOPORT_RUNTIME_DIR` changes the runtime folder only, for example for a second runner in tests.
