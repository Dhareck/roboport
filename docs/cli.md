# Command line
This page lists every `roboport` command.
Run `roboport <command> --help` to see the same information in the terminal.

## Session targets
Many commands take a `TARGET` that names a session.
roboport finds the session in the order that follows:
1. The session id, for example `3`
2. The full session name, for example `review`
3. The start of one session name, for example `rev`, if no other name starts with the same text

roboport ignores upper and lower case in names.

Use quotes for names with spaces, for example `"fix the bug"`.
`roboport ls` shows the ids and names.

The same rules as pseudocode:

```text
resolve(target):
    if target is a number and a session has that id:
        return that session
    if a session name equals target (case ignored):
        return that session
    matches = sessions whose name starts with target (case ignored)
    if matches has 1 session:  return that session
    if matches is empty:       error "no session matches"
    else:                      error "matches N sessions", with their names and ids
```

## roboport
```bash
roboport
```

Opens the [IDE](ide.md).
Starts the runner first, if the runner does not run.

## roboport new
```bash
roboport new [OPTIONS] [PROMPT]... [-- COMMAND...]
```

Starts a new session and attaches to the session.

| Option | Meaning |
|---|---|
| `PROMPT` | the first prompt for the agent; all words become one prompt |
| `-H`, `--harness NAME` | the harness preset from the configuration; the default is `claude` |
| `-s`, `--shell` | start a plain shell instead of an agent |
| `-- COMMAND` | start this command instead of a harness |
| `-n`, `--name NAME` | the session name; the default comes from the prompt |
| `-C`, `--cwd DIR` | the working folder; the default is the current folder |
| `-d`, `--detach` | do not attach; print the session id |
| `--vm` | start the session in a DevVM |

Examples:

```bash
roboport new "add a --verbose option"
roboport new -s -n scratch
roboport new -d -- htop
roboport new --vm -C ~/dev/api "update the dependencies"
```

## roboport attach
```bash
roboport attach [TARGET]
```

Shows one session full screen.
With no target, attaches to the session with the most recent activity.
Push the prefix key and `d` to detach.
A client cannot attach to the session that the client runs in.

## roboport ls
```bash
roboport ls
```

Lists the sessions with id, status, project, name, parent id, idle time and title.
The parent id is `-` for a session that you started, and the id of the parent session for a helper session.
This command does not start the runner.
If the runner does not run, the command prints `runner is not running`.

## roboport saved
```bash
roboport saved
```

Lists the sessions that the last runner saved before the runner stopped.
The list has the name, a mark and the folder of each session.

| Mark | Meaning |
|---|---|
| `resumes` | the harness continues its last conversation in the folder |
| `fresh start` | the harness has no `continue_args`, so it starts new |
| `shell` | a shell in the folder |
| `lost (DevVM)` | the VM disk is gone; the mark shows the branch to fetch, if any |

If no runner runs, this command starts one.
The IDE shows the same list in a popup at the start of the IDE.

## roboport restore
```bash
roboport restore
```

Starts all saved sessions again, except the DevVM sessions.

- A `claude` session starts as `claude --continue` in its folder, so the conversation comes back
- A shell session starts a shell in its folder; each extra tab starts a shell
- roboport does not restore the splits of a tab; each tab has 1 pane
- A session that cannot start stays in the saved list, and the command prints the reason
- To forget the saved sessions, push `d` in the IDE popup

## roboport kill
```bash
roboport kill TARGET
roboport kill TARGET --with-helpers
```

Stops all programs of the session and removes the session.
For a DevVM session, roboport also stops and removes the VM.

- Without `--with-helpers`, the helper sessions of the session continue to run and move to the top level
- With `--with-helpers`, roboport also kills the helper sessions that the session started, and the helper sessions of those

## roboport capture
```bash
roboport capture [TARGET]
```

Prints the visible text of the active pane of a session.
Use this command in scripts, or to see a session without attaching.

## roboport send
```bash
roboport send TARGET [TEXT] [-k KEY]...
```

Types text into the active pane of a session, then pushes the keys.

```bash
roboport send review "run the tests"  -k enter
roboport send 3 -k ctrl+c
```

Key names:
- `enter`, `esc`, `tab`, `space`, `backspace`, `delete`
- `up`, `down`, `left`, `right`, `home`, `end`, `pgup`, `pgdn`
- `f1` to `f12`, and single letters or signs
- Add `ctrl+`, `alt+` or `shift+` in front, for example `ctrl+c`

## roboport fetch
```bash
roboport fetch TARGET
```

Copies the session branch from the VM into your repository on the host.
The command works for DevVM sessions only.

The branch name is `roboport/<name>-<id>`, for example `roboport/fix-the-bug-4`.
Your working tree and your current branch do not change.
See [DevVM sessions](devvm.md#get-the-work-back).

## roboport diff
```bash
roboport diff TARGET
```

Shows the diff stat and the diff of the session branch against its base commit.
The command works for DevVM sessions only. `TARGET` is a name or an id, as for `roboport fetch`.

- Git runs in the VM; your machine only reads the text
- The first lines show the branch, the base and tip commits, the number of commits and the number of commits that are not fetched
  - `?` instead of a number means that roboport does not know it
- Files with changes that are not committed are not in the diff, and the fetch does not copy them
- The runner removes terminal escape sequences and characters that hide text; the output shows how many characters it removed
- A diff larger than 512 KiB is cut at a whole line, and the output says so
- If stdout is a terminal, the output has colors and a hint about `roboport fetch`; in a pipe the output is plain text

```bash
roboport diff "add input checks" | less
```

## roboport completions
```bash
roboport completions bash
roboport completions zsh
roboport completions fish
```

Prints a script that adds tab completion for `roboport` to your shell.
The script asks `roboport` for the completions each time you push the tab key, so new commands and options work after an update.
Load the script again after you update roboport.

Add 1 line to the start file of your shell:

| Shell | File | Line |
|---|---|---|
| bash | `~/.bashrc` | `source <(roboport completions bash)` |
| zsh | `~/.zshrc`, after `compinit` | `source <(roboport completions zsh)` |
| fish | `~/.config/fish/config.fish` | `roboport completions fish \| source` |

- `roboport att` and the tab key gives `attach`
- `roboport attach` and the tab key shows the names of your sessions; type digits to see the ids
- The session names complete only while the runner runs; completion never starts the runner
- The commands that take a `TARGET` complete session names: `attach`, `kill`, `capture`, `send`, `fetch` and `diff`

## roboport secret
```bash
roboport secret set NAME
roboport secret ls
roboport secret rm NAME
```

- `set` asks for the value with no echo, or reads the value from a pipe
- `ls` shows the names only; `(plain file)` marks a secret without encryption
- `rm` deletes the secret

Names use `a` to `z`, `0` to `9`, `-` and `_`.
See [Secrets and tokens](secrets.md).

## roboport devvm build
```bash
roboport devvm build [--project NAME]
```

Builds the VM disk image now, and prints its path.
roboport also builds the image when the first DevVM session starts.
If the image exists already, the command only prints the path.

- With no option, the command uses the settings of the project of the current folder, if your config has a `[project.NAME]` table for it
- `--project NAME` uses the settings of `[project.NAME]`; the command fails if the config has no such table
- A project with its own `setup` gets its own image, so build it with this option to have the image ready before the first session
- The shell completes `NAME` from the project tables of your config
- See [Settings for each project](devvm.md#settings-for-each-project)

## roboport runner
```bash
roboport runner start
roboport runner stop
roboport runner status
roboport runner stdio [--profile owner|remote]
```

- `start` runs the runner in the foreground; normally the first `roboport` command starts the runner for you
- `stop` stops the runner, all sessions and all VMs
- `status` shows if the runner runs
- `stdio` connects standard input and output to the runner; use this command as an SSH forced command

The `remote` profile cannot see or start naked sessions.
See [Security model](security.md#remote-access).
