# Command line
This page lists every `roboport` command.
Run `roboport <command> --help` to see the same information in the terminal.

## Command groups
The commands are in groups:

| Group | Commands |
|---|---|
| `roboport thread` (short: `roboport t`) | `new`, `attach`, `ls`, `saved`, `restore`, `done`, `kill`, `capture`, `send`, `fetch`, `diff`, `archive` |
| `roboport project` (short: `roboport p`) | `attach`, `ls`; with no command it opens the project view |
| `roboport runner` | `start`, `stop`, `status`, `stdio` |
| `roboport secret` | `set`, `ls`, `rm` |
| `roboport devvm` | `build` |
| no group | `completions` |

3 thread commands are also at the top level, because you use them most:

| Short form | Same as |
|---|---|
| `roboport new` | `roboport thread new` |
| `roboport attach`, `roboport a` | `roboport thread attach` |
| `roboport done` | `roboport thread done` |

```mermaid
flowchart LR
    rp["roboport"] --> thread["thread (t)"]
    rp --> project["project (p)"]
    project --> pcmd["attach (a), ls"]
    rp --> runner
    rp --> secret
    rp --> devvm
    rp --> completions
    rp -. "short forms" .-> new & attach & done
    thread --> tnew["new, attach (a), done"]
    thread --> tlist["ls, saved, restore"]
    thread --> tuse["kill, capture, send"]
    thread --> tvm["fetch, diff"]
    thread --> tarch["archive ls | show | restore | rm"]
```

Examples:

```bash
roboport thread ls
roboport t kill review
roboport p
roboport new "add a --verbose option"
```

## Thread targets
Many commands take a `TARGET` that names a thread.
roboport finds the thread in the order that follows:
1. The thread id, for example `3`
2. The full thread name, for example `review`
3. The start of one thread name, for example `rev`, if no other name starts with the same text

roboport ignores upper and lower case in names.

Use quotes for names with spaces, for example `"fix the bug"`.
`roboport thread ls` shows the ids and names.

The same rules as pseudocode:

```text
resolve(target):
    if target is a number and a thread has that id:
        return that thread
    if a thread name equals target (case ignored):
        return that thread
    matches = threads whose name starts with target (case ignored)
    if matches has 1 thread:  return that thread
    if matches is empty:       error "no thread matches"
    else:                      error "matches N threads", with their names and ids
```

## roboport
```bash
roboport
```

Opens the [IDE](ide.md).
Starts the runner first, if the runner does not run.

## roboport project
```bash
roboport project
roboport project attach [NAME]
roboport p a [NAME]
```

Opens the IDE with only the threads of 1 project. See [Project view](ide.md#project-view).

- With no `NAME`, roboport uses the git repository of the current folder, else the project of the thread that the IDE showed last
- `NAME` is a project name from `roboport project ls`; the name of the git repository of the current folder also works when it has no threads yet
- The shell completes `NAME` from the projects that have threads, while the runner runs
- If roboport finds no project, the command prints an error and does not open the IDE

## roboport project ls
```bash
roboport project ls
```

Lists the projects that have threads, with the number of threads, the number of waiting threads and the idle time of the newest activity.
`~` is the group of threads outside a git repository.
This command does not start the runner.
If the runner does not run, the command prints `runner is not running`.

```text
PROJECT  THREADS  WAITING   IDLE
api            1        0     3m
web            2        1     0s
~              1        0     1h
```

## roboport thread new
```bash
roboport thread new [OPTIONS] [PROMPT]... [-- COMMAND...]
roboport new [OPTIONS] [PROMPT]... [-- COMMAND...]
```

Starts a new thread and attaches to the thread.
`roboport new` is the short form.

| Option | Meaning |
|---|---|
| `PROMPT` | the first prompt for the agent; all words become one prompt |
| `-H`, `--harness NAME` | the harness preset from the configuration; the default is `claude` |
| `-s`, `--shell` | start a plain shell instead of an agent |
| `-- COMMAND` | start this command instead of a harness |
| `-n`, `--name NAME` | the thread name; the default comes from the prompt |
| `-C`, `--cwd DIR` | the working folder; the default is the current folder |
| `-d`, `--detach` | do not attach; print the thread id |
| `--vm` | start the thread in a DevVM |
| `--no-parent` | inside a roboport thread: start the new thread at the top level |

If you run `roboport new` in a pane of a roboport thread, the new thread is a child of that thread.
The [IDE](ide.md#the-sidebar) shows the child under its parent thread, and `roboport thread ls` shows the parent id.
For example, an agent in a thread can start a helper agent, and the helper shows under the agent thread.

- roboport finds the parent from the `ROBOPORT_THREAD` variable, which each pane has
- The parent is only for the tree: the child gets no access from the parent
- If the parent thread does not exist, the new thread starts at the top level
- `--no-parent` starts the new thread at the top level

The child counts as a helper thread of its parent only for `roboport thread kill --with-helpers`.
For all other rules the child is a separate thread:
- The archive can archive the child and the parent separately; a child whose parent is gone moves to the top level
- The agent in the child can start as many levels of helpers as an agent in a top level thread
- The [agent API](agent-api.md) does not see it: an agent in a DevVM cannot list or kill it, also when the agent kills its own helper

Examples:

```bash
roboport new "add a --verbose option"
roboport new -s -n scratch
roboport new -d -- htop
roboport new --vm -C ~/dev/api "update the dependencies"
roboport new -d --no-parent -s -n scratch
```

## roboport thread attach
```bash
roboport thread attach [TARGET]
roboport attach [TARGET]
roboport a [TARGET]
```

`roboport attach` and `roboport a` are the short forms.

Shows one thread full screen.
With no target, attaches to the thread with the most recent activity.
Push the prefix key and `d` to detach.
A client cannot attach to the thread that the client runs in.

## roboport thread ls
```bash
roboport thread ls
```

Lists the threads with id, status, project, name, parent id, idle time and title.
The status is `done` for an idle thread that is marked as done.
The parent id is `-` for a thread at the top level.
For a helper thread, and for a thread that `roboport new` started in a pane of another thread, it is the id of that thread.
This command does not start the runner.
If the runner does not run, the command prints `runner is not running`.

## roboport thread saved
```bash
roboport thread saved
```

Lists the threads that the last runner saved before the runner stopped.
The list has the name, a mark and the folder of each thread.

| Mark | Meaning |
|---|---|
| `resumes` | the harness continues its last conversation in the folder |
| `fresh start` | the harness has no `continue_args`, so it starts new |
| `shell` | a shell in the folder |
| `lost (DevVM)` | the VM disk is gone; the mark shows the branch to fetch, if any |

If no runner runs, this command starts one.
The IDE shows the same list in a popup at the start of the IDE.

## roboport thread restore
```bash
roboport thread restore
```

Starts all saved threads again, except the DevVM threads.

- A `claude` thread starts as `claude --continue` in its folder, so the conversation comes back
- A shell thread starts a shell in its folder; each extra tab starts a shell
- roboport does not restore the splits of a tab; each tab has 1 pane
- A thread that cannot start stays in the saved list, and the command prints the reason
- A thread that `roboport new` started in a pane of another thread is saved, but it starts again at the top level, without its parent
- roboport does not save helper threads that an agent started with the agent API
- To forget the saved threads, push `d` in the IDE popup

## roboport thread done
```bash
roboport done TARGET
roboport done TARGET --undo
roboport done --recap "tests pass"
```

`roboport done` is the short form of `roboport thread done`.

Marks a thread as done, so it goes into the "N more..." line at once. See [Done threads and the archive](ide.md#done-threads-and-the-archive).

- With a `TARGET` (a name or an id, as for `roboport thread fetch`), this is your own mark
- With no `TARGET`, the command marks the thread that it runs in (it reads `$ROBOPORT_THREAD`), as a hint of the agent
  - A hint hides the thread, but it never starts the archive timer, and it cannot remove your own mark
  - This is the command for an agent in a naked thread; in a DevVM the agent uses `roboport-agent done`
- `--undo` removes the mark
- `--recap TEXT` gives a short text; roboport shows it in a notification and in the footer of the IDE

## roboport thread archive
```bash
roboport thread archive ls
roboport thread archive add TARGET
roboport thread archive show ID
roboport thread archive restore ID
roboport thread archive rm ID
```

Works with the threads that roboport stopped after they were done. These commands start the runner if it is not running.
`ID` is the number in the first column of `ls`. `TARGET` is the name or the id of a running thread, as for `roboport thread fetch`.

| Command | What it does |
|---|---|
| `ls` | lists the records with id, name, mark, age and folder |
| `add TARGET` | archives a running thread now, without a done mark, and prints the id of the record; the same rules apply as for `a` in the [IDE menu](ide.md#the-archive) |
| `show ID` | shows one record: the folder, the branch, the recap of the agent and the last screen |
| `restore ID` | starts the thread again and removes the record; a failed start keeps the record |
| `rm ID` | forgets a record |

| Mark | Meaning |
|---|---|
| `resumes conversation` | a restore starts the conversation again by its id, for example `claude --resume <id>` or `pi --session <id>` |
| `resumes last in folder` | roboport has no conversation id; a restore continues the last conversation in the folder |
| `fresh start` | the harness cannot continue a conversation |
| `shell` | a shell in the folder |
| `lost (DevVM), branch B` | the VM disk is deleted, so the thread cannot start again; the branch `B` in your repo has the commits |

- The archive keeps the 200 newest records
- The records are in `threads.json` in the state folder (mode 0600), with the list of saved threads
- Only the owner of the runner can use these commands

## roboport thread kill
```bash
roboport thread kill TARGET
roboport thread kill TARGET --with-helpers
```

Stops all programs of the thread and removes the thread.
For a DevVM thread, roboport also stops and removes the VM.

- Without `--with-helpers`, the helper threads of the thread continue to run and move to the top level
- With `--with-helpers`, roboport also kills the helper threads that the thread started, and the helper threads of those

## roboport thread capture
```bash
roboport thread capture [TARGET]
```

Prints the visible text of the active pane of a thread.
Use this command in scripts, or to see a thread without attaching.

## roboport thread send
```bash
roboport thread send TARGET [TEXT] [-k KEY]...
```

Types text into the active pane of a thread, then pushes the keys.

```bash
roboport thread send review "run the tests" -k "<cr>"
roboport thread send 3 -k "<c-c>"
```

Keys use the vim notation, the same as the [IDE keys](config.md#key-notation):
- A single letter or sign is that key; a capital letter is the shifted key
- `<cr>`, `<esc>`, `<tab>`, `<space>`, `<bs>`, `<del>`
- `<up>`, `<down>`, `<left>`, `<right>`, `<home>`, `<end>`, `<pageup>`, `<pagedown>`
- `<f1>` to `<f24>`
- Modifiers: `<c-c>` is ctrl+c, `<a-h>` is alt+h, `<s-tab>` is shift+tab
- Quote keys with `<` and `>` in the shell, for example `-k "<cr>"`

## roboport thread fetch
```bash
roboport thread fetch TARGET
```

Copies the thread branch from the VM into your repository on the host.
The command works for DevVM threads only.

After a fetch, roboport asks the VM again. If the VM has no commits that are not fetched and no files that are not committed, and the agent is idle, roboport marks the thread as done and the command prints `(marked done)`.

The branch name is `roboport/<name>-<id>`, for example `roboport/fix-the-bug-4`.
Your working tree and your current branch do not change.
See [DevVM threads](devvm.md#get-the-work-back).

## roboport thread diff
```bash
roboport thread diff TARGET
```

Shows the diff stat and the diff of the thread branch against its base commit.
The command works for DevVM threads only. `TARGET` is a name or an id, as for `roboport thread fetch`.

- Git runs in the VM; your machine only reads the text
- The first lines show the branch, the base and tip commits, the number of commits and the number of commits that are not fetched
  - `?` instead of a number means that roboport does not know it
- Files with changes that are not committed are not in the diff, and the fetch does not copy them
- The runner removes terminal escape sequences and characters that hide text; the output shows how many characters it removed
- A diff larger than 512 KiB is cut at a whole line, and the output says so
- If stdout is a terminal, the output has colors and a hint about `roboport thread fetch`; in a pipe the output is plain text

```bash
roboport thread diff "add input checks" | less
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
- `roboport attach` and the tab key shows the names of your threads; type digits to see the ids
- The thread names complete only while the runner runs; completion never starts the runner
- `roboport t k` and the tab key gives `kill`
- The commands that take a `TARGET` complete thread names: `attach`, `done` and the `thread` commands `attach`, `done`, `kill`, `capture`, `send`, `fetch` and `diff`
- `thread archive show`, `thread archive restore` and `thread archive rm` complete the record ids
- `thread archive add` completes the thread names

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
roboport also builds the image when the first DevVM thread starts.
If the image exists already, the command only prints the path.

- With no option, the command uses the settings of the project of the current folder, if your config has a `[project.NAME]` table for it
- `--project NAME` uses the settings of `[project.NAME]`; the command fails if the config has no such table
- A project with its own `setup` gets its own image, so build it with this option to have the image ready before the first thread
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
- `stop` stops the runner, all threads and all VMs
- `status` shows if the runner runs
- `stdio` connects standard input and output to the runner; use this command as an SSH forced command

The `remote` profile cannot see or start naked threads.
See [Security model](security.md#remote-access).
