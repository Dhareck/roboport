# Configuration
roboport reads `~/.config/roboport/config.toml`.
The file is optional; every setting has a default.
An unknown setting is an error, so a typing mistake does not go unseen.
The runner reads the file at its start, so run `roboport runner stop` after a change.

## Full example with the defaults
```toml
[ui]
prefix = "ctrl+space"
sidebar = true
sidebar_width = 30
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

[harness.claude]
command = ["claude"]
prompt_arg = true
claude_hooks = true
continue_args = ["--continue"]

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
sync = [".claude/settings.json", ".claude/CLAUDE.md", ".claude/agents", ".claude/skills", ".claude/commands", ".claude/themes", ".bashrc", ".inputrc"]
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
| `prefix` | `"ctrl+space"` | the prefix key, for example `"ctrl+b"` or `"ctrl+a"` |
| `sidebar` | `true` | show the sidebar when the IDE opens |
| `sidebar_width` | `30` | the default sidebar width in columns; a width that you set with the mouse is kept in `ui.toml` and replaces it |
| `collapse_idle_after` | `3600` | seconds of no activity before an idle session goes into "N more..." |
| `notifications` | `true` | send desktop notifications with `notify-send`, from the IDE or, with no IDE open, from the runner |
| `mouse` | `true` | use the mouse in the IDE; this also shows the tab bar with its buttons at all times |
| `set_title` | `true` | set the title of the terminal window or tab; see [Terminal title](ide.md#terminal-title) |
| `project_dirs` | `[]` | folders that hold your projects; the composer Dir field finds their subfolders |
| `theme` | `"terminal"` | the colors of the IDE; see [Themes](#themes) |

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
| `accent` | focus, the active tab, the session on screen |
| `dim` | secondary text and lines |
| `on_accent` | text on an accent background |
| `selection_bg`, `selection_fg` | the cursor row in lists |
| `popup_bg` | list rows in popups |
| `working` | the spinner of a working session |
| `waiting` | a session that waits for input, with no known reason |
| `question` | Claude asks a question |
| `attention` | Claude waits for a permission decision or a plan approval |
| `ok`, `error` | a program that stopped with exit code 0, or with an error |
| `project` | project names in the sidebar, the title on the start screen |
| `key` | key hints and buttons |
| `message` | messages in the footer and the search prompt |

The IDE does not start if the theme name or a color is not valid, and shows the reason.

## [runner]
| Setting | Default | Meaning |
|---|---|---|
| `shell` | `$SHELL` | the shell for new shell panes in naked sessions |
| `scrollback` | `10000` | lines of history for each pane |
| `keep_exited` | `true` | keep a pane open after its program stops, so you can read the output; shells always close |
| `clipboard_write` | `true` | let programs in naked sessions copy text to your clipboard (OSC 52) |

Programs in DevVM sessions can never write to your clipboard.

## [harness.NAME]
A harness is an agent program that roboport can start.
roboport has the `claude` harness by default.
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
| `claude_hooks` | `false` (`true` for `claude`) | add Claude Code hooks that tell roboport about questions, plans and permission prompts |
| `continue_args` | `[]` (`["--continue"]` for `claude`) | arguments that continue the last conversation; roboport adds them when it restores a saved session |

With `claude_hooks`, roboport starts the program as `claude --settings '<hooks>'`.
The `--settings` flag applies to that one process only, so roboport does not change your Claude settings files.
Each hook only writes a status code to the pane terminal, and makes no permission decision.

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
| `clipboard_write` | `true` | let programs in DevVM sessions copy text to your clipboard (OSC 52) |

A change to `base_image`, `setup` or `disk_gb` makes roboport build a new image on the next DevVM start.
A different base image must have `sh`, `git` and a CA bundle.
The base image must also keep user id 1000 free for roboport.

## [devvm.network]
| Setting | Default | Meaning |
|---|---|---|
| `presets` | `["agent", "github"]` | named domain lists: `agent`, `github`, `registries`, `full`, `none` |
| `allow` | `[]` | extra domains; `"*.example.com"` allows all subdomains of `example.com` |
| `ports` | `[443, 80]` | the ports that the VM can use |

See [DevVM sessions](devvm.md#network) for the domains of each preset.

## [devvm.secret_env]
Each line maps an environment variable in the VM to a secret from `roboport secret set`.

```toml
[devvm.secret_env]
CLAUDE_CODE_OAUTH_TOKEN = "claude"
OPENAI_API_KEY = "openai"
```

If you did not set the secret, the VM starts without the variable, and the pane shows a note.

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
