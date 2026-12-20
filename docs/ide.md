# The IDE
The IDE is the full-screen view of roboport; the command `roboport` with no arguments opens the IDE.
The IDE shows all threads in a sidebar, and the active thread in panes on the right.
After you close the IDE, all threads continue to run in the runner.
`roboport project` opens the IDE for 1 project only (see [Project view](#project-view)).

![A recording of the IDE: the start screen, the composer that starts a thread, the agent working in a pane, a split pane and the help popup](img/ide.gif)

The recording is generated, not a video of a real session.
It runs the sample harness of the `demos` folder.
See [the demo folder](../demos/README.md) for the tape and for the command that makes the GIF again.

## Screen parts
![The IDE screen, with the sidebar, the tab bar, 2 panes, the prefix menu and the sidebar footer](img/ide-screen.svg)

- **Sidebar** (left): projects, and the threads of each project, with a status icon
- **Tab bar** (top right, or bottom right with `tabbar_position = "bottom"`): the tabs of the active thread, each with a status icon; a dim `│` separates the tabs
- **Panes** (right): the terminals of the active tab, with a 1-cell line between panes
- **Sidebar footer** (bottom left): the latest message, for example "fetched ..." or "review asks a question", or else the roboport name and version
- **Approval band** (bottom, full width): shows only when an agent in a DevVM asks for more access; see [Approvals](#approvals)

The sidebar:
- groups threads by project, which is the name of the git repository of the thread folder
- shows `vm` after the name of a DevVM thread
  - `vm:3` means that the VM branch has 3 commits that are not in your repo yet
  - `vm:?` means that roboport does not know the number, for example when the VM is stopped; `?` never means 0
  - `vm` alone means that all commits are fetched, or that the thread has no repo
  - the number refreshes when the agent finishes a turn, after a fetch, and about every minute
- shows a mark before the name of a helper thread that an agent started, or that `roboport new` started in a pane of another thread
- shows ` !` after the name of a done thread that roboport would not archive; select the thread and the footer tells why (see [Done threads and the archive](#done-threads-and-the-archive))
- names a thread that has no name from you after the title of its first tab:
  - an agent thread shows the topic from the agent title, for example `fix-parser`
  - a shell thread shows the program that runs, for example `nvim`, and `shell` at the prompt
- keeps a name that you set with rename or `-n`

## Start screen
The IDE shows the start screen in the pane area when no thread is on screen.

![The start screen: a drone hub in 3D, with drones that carry crates and charge on the pads](img/start-screen.gif)

- The start screen shows a drone hub, the roboport name and 2 key hints: the key that starts a new thread, and the key that shows all keys
- The drone hub is a 3D animation: the camera turns around the hub, and drones take off, fly around the hub and land
- The drones carry crates between the crate pile on the ground and the cargo pad of the hub
- A drone charges on a pad: the dome of the drone becomes bright, and the light ring of the pad fills
- If a pad is not free, a drone waits beside the pad with a light that blinks
- At regular intervals the beacon flashes, and a ring of light moves out from the hub on the ground
- The hub grows with the pane area
- If the pane area is too small for the hub, the start screen shows only the name and the key hints
- The theme colors `accent`, `dim`, `working`, `attention`, `key`, `error` and `ok` give the colors of the hub, of the drones and of the crates (see [Themes](config.md#themes))
- The hub uses 24-bit colors, and the empty cells keep the background of your terminal
- With a palette number as theme color, for example in the `terminal` theme, the hub uses a fixed color for the number, not the color of your terminal palette

## Status icons
- no icon: idle; the agent does not work and does not wait for you
- spinner: working; the agent shows a spinner in its title, or reports progress
- `●` (orange): the agent waits for a permission decision
- `◆` (orange): Claude waits for you to approve a plan
- `?` (blue): the agent asks you a question
- `●` (yellow): the agent needs your input for another reason, for example a bell or a notification
- `◉` (blue, theme color `done`): the thread is marked as done and the agent is idle
- `✓` (green): the program stopped with exit code 0
- `✗` (red): the program stopped with an error

On the active tab, the icon shows in a block of its color, with the icon in the terminal background color, so that the icon stays visible on the highlighted tab.

The orange and blue icons need one of these:
- the Claude Code hooks of the `claude` harness (see `hooks` in the [configuration](config.md#harnessname))
- a program that reports its state with the Program Status Protocol (OSC 7501), for example `pi`

Other agents show the yellow icon.

When a program reports its state with OSC 7501, roboport uses only that report, and no longer guesses the state from the title or from the progress.
The pane answers the OSC 7501 query, so a program knows that roboport reads the reports.

Idle threads that have had no activity for 1 hour go into a "N more..." line at the bottom of their project.
Change the time with `collapse_idle_after` in the [configuration](config.md).
A thread that is marked as done goes into the line at once, with no wait.

The status changes as the agent works:

```mermaid
stateDiagram-v2
    state "Working (spinner)" as Working
    state "Waiting (yellow dot)" as Waiting
    state "Idle (dim circle)" as Idle
    state "In the N more... line" as Collapsed
    state "Done (blue circle)" as Done
    state "Archived (record only)" as Archived
    state "Exited OK (green check)" as ExitedOK
    state "Exited with error (red x)" as ExitedError
    [*] --> Working: the thread starts
    Working --> Waiting: the agent asks a question
    Waiting --> Working: you answer
    Working --> Idle: the agent stops work
    Idle --> Working: you send a prompt
    Idle --> Collapsed: 1 hour with no activity
    Collapsed --> Working: new activity
    Idle --> Done: you, the agent, or a clean fetch marks it
    Done --> Collapsed: at once
    Done --> Working: you type, or the agent starts work
    Collapsed --> Archived: archive_after, if you marked it and nothing is lost
    Working --> ExitedOK: exit code 0
    Working --> ExitedError: exit code not 0
    Idle --> ExitedOK: exit code 0
```

## The prefix key
Most roboport commands start with the prefix key.
The default prefix key is `<c-space>` (ctrl+space).
The docs and the IDE write keys in vim notation: `<c-a>` is ctrl+a, `<a-h>` is alt+h, and a capital letter is the shifted key (see [Key notation](config.md#key-notation)).
Push the prefix key, release the prefix key, then push the command key.
After the prefix key, a small menu shows all command keys.

To send `<c-space>` to the program in the pane, push the prefix key 2 times.

```mermaid
flowchart LR
    prefix["push the prefix key"] --> menu["the menu shows the command keys"]
    menu --> cmd["push a command key, for example v"]
    cmd --> action["roboport does the command"]
    menu --> again["push the prefix key again"]
    again --> pane["the prefix key goes to the program in the pane"]
```

### Commands after the prefix key
Each key runs a named command.
The command name is in the last column.
You can change the keys in the [configuration](config.md#keys).

| Key | Action | Command |
|---|---|---|
| `c` | open the composer to start a new thread | `thread.new` |
| `t` | open a new tab with a shell | `tab.new` |
| `v`, `%` or `\|` | split the pane to the right | `pane.split_right` |
| `s`, `"` or `-` | split the pane down | `pane.split_down` |
| `x` | close the pane; for the last pane of the thread, roboport asks first, because the thread stops | `pane.close` |
| `z` | zoom the pane to the full tab, or restore the layout (the tab bar shows `[z]`) | `pane.zoom` |
| `h` `j` `k` `l` | move to the pane on the left, below, above, right | `pane.focus_left`, `pane.focus_down`, `pane.focus_up`, `pane.focus_right` |
| `H` `J` `K` `L` | move the split line of the pane 1 column or row left, down, up, right; the menu stays open, so push the key again to repeat; `<esc>` ends it | `pane.resize_left`, `pane.resize_down`, `pane.resize_up`, `pane.resize_right` |
| `[` and `]` | go to the previous or next tab | `tab.prev`, `tab.next` |
| `{` and `}` | move the active tab to the left or right; at the end of the tab bar, the tab goes to the other end | `tab.move_left`, `tab.move_right` |
| `1` to `9` | go to tab 1 to 9 | `tab.select_1` to `tab.select_9` |
| `n` and `p` | go to the next or previous thread | `thread.next`, `thread.prev` |
| `f` or `w` | find a thread by name (fuzzy search) | `thread.find` |
| `r` | rename the thread | `thread.rename` |
| `X` | kill the thread (asks first) | `thread.kill` |
| `D` | mark the thread as done, or remove the mark (see [Done threads and the archive](#done-threads-and-the-archive)) | `thread.toggle_done` |
| `G` | DevVM only: show the diff of the thread branch (see [Review before fetch](#review-before-fetch)) | `devvm.review` |
| `g` | DevVM only: copy the thread branch into your repo | `devvm.fetch` |
| `<pageup>` or `u`, `<pagedown>` | scroll the pane up or down | `pane.scroll_up`, `pane.scroll_down` |
| `/` | search the scrollback of the pane (see [Search the scrollback](#search-the-scrollback)) | `pane.search` |
| `b` | show or hide the sidebar | `sidebar.toggle` |
| `e` | move to the sidebar | `sidebar.focus` |
| `:` | open the command palette (see [The command palette](#the-command-palette)) | `palette.open` |
| `q` or `d` | close the IDE; threads continue to run | `quit` |
| `?` | show all keys; `j`, `k`, `<pagedown>` and `<pageup>` scroll a long list | `help` |

Some commands have no key, for example `thread.archive`.
Run them from the command palette, or give them a key in the configuration.

## Review before fetch
Push the prefix key and `G` to look at the work of a DevVM thread before you fetch it.
The popup shows:
- the branch name, and the base and tip commits
- the number of commits, and how many are not fetched yet
- the number of files with changes that are not committed; the fetch does not copy these files
- the diff stat, then the diff of the branch against its base, in color

| Key | Action |
|---|---|
| `j`, `k`, `up`, `down` | scroll 1 line |
| `pgdn` or `space`, `pgup` | scroll a page |
| `g` or `home`, `G` or `end` | go to the top or the bottom |
| mouse wheel | scroll 3 lines |
| `enter` | fetch the branch (the same as the prefix key and `g`) and close the popup |
| `esc` or `q` | close the popup |

- The VM runs git; your machine only reads the text
- The runner removes terminal escape sequences and characters that hide text before the text reaches the IDE; the popup shows how many characters it removed
- A diff larger than 512 KiB is cut at a whole line, and the popup says so

## Done threads and the archive
A done thread is a thread whose work is finished.
roboport hides a done thread in the "N more..." line, and later it can stop the thread and keep a record.

### Mark a thread as done
| Who | How |
|---|---|
| you | push the prefix key and `D`, or `d` in the sidebar, or `roboport done NAME` |
| the agent | `roboport-agent done` in a DevVM, or `roboport done` on the host (see [Agent API](agent-api.md#tell-roboport-that-the-work-is-done)) |
| roboport | after `roboport thread fetch` (or `g` in the IDE) took the whole branch (see [DevVM threads](devvm.md#get-the-work-back)) |

- The done key on a done thread removes the mark; on a thread that the agent marked, it confirms the mark
- A mark of the agent is a hint only: it hides the thread, but it never starts the archive timer
- The mark ends when you type or paste into the thread, or when you open a new tab or split
- The mark ends when the agent starts to work, or waits for you again (a spinner in the title, progress, a bell, a notification or a hook)
- Plain output does not end the mark, so a program that redraws a status line does not undo it
- A thread on screen, a working thread and a waiting thread stay in the sidebar, also when they are done
- If the agent gives a recap with its mark, roboport shows a notification with the recap; select the thread to see the recap in the footer

### The archive
After `archive_after` seconds (default 1 day, see [configuration](config.md)), roboport stops a thread that you marked as done and keeps a record.
The record has the name, the folder, the harness, the branch, the last screen and the Claude conversation id.

roboport never archives:
- a thread with a mark of the agent only
- a thread that you look at, that works, or that waits for you
- a thread that has helper threads, and a helper thread
    - Here a helper thread is a thread that an agent started with the [agent API](agent-api.md). A thread that `roboport new` started in a pane is a separate thread for the archive
- a DevVM thread that has commits that are not fetched, or files that are not committed (the VM disk is deleted when the thread stops)
- a DevVM thread that has no repo, because its files are only in the VM
- a DevVM thread when roboport cannot read the VM

In these DevVM cases the sidebar shows ` !` after the name, and the footer shows the reason, for example `not archived: 3 commits not fetched`.
Run `roboport thread fetch` to take the work; the fetch marks the thread as done again, and the timer starts then.

Stopping a thread ends all its tabs and all programs in them, for example a dev server in a shell tab.

Use the archive with the command line: `roboport thread archive ls`, `add`, `show`, `restore` and `rm` (see [Command line](cli.md#roboport-thread-archive)).
The IDE has no archive list.

The right-click menu of a sidebar thread can archive a thread now and then (`a`), without a done mark.
The footer shows "archived as record N" when the record is written.
Roboport still refuses a thread that has helper threads, and a DevVM thread with commits that are not fetched or files that are not committed.

```mermaid
flowchart TD
    done["thread marked as done"] --> who{"mark of you or of a fetch?"}
    who -- "no, the agent" --> stay["hidden only, no archive"]
    who -- yes --> time{"archive_after passed?"}
    time -- no --> wait["wait"]
    time -- yes --> busy{"on screen, busy, waiting, or has helpers?"}
    busy -- yes --> wait
    busy -- no --> vm{"DevVM thread?"}
    vm -- no --> save["write the record, stop the thread"]
    vm -- yes --> clean{"all commits fetched, no uncommitted files?"}
    clean -- yes --> save
    clean -- no --> warn["warning ! in the sidebar, ask again in 1 minute"]
```

## Search the scrollback
Push the prefix key and `/` to search the text of the active pane, with the scrollback.
A search field shows on the last row of the pane.

1. Type the text to find. The search starts while you type, and the view scrolls to the last match.
2. Push `enter` to keep the matches and leave the field.
3. Push `n` for the next match (down), or `N` for the previous match (up). The search goes around at the end.
4. Push `/` to change the text.
5. Push `esc` to end the search and go back to the live view.

Notes:
- The field shows the number of the current match, and the number of matches, for example `3/12`, or `no match`
- All matches show with the selection colors; the current match has the colors swapped
- A query with no upper case letter ignores case; a query with an upper case letter matches the case
- The search finds text that wraps over 2 rows, and wide characters
- A program on the alternate screen, for example `vim`, has no scrollback; the search finds only the text on the screen
- While the search is active, keys do not go to the program in the pane; `PgUp` and `PgDn` scroll the pane
- If you move to another pane, the search ends

## Keys without the prefix
| Key | Action | Command |
|---|---|---|
| `<a-h>`, `<a-j>`, `<a-k>`, `<a-l>` | move to the next pane in that direction; from the leftmost pane, `<a-h>` moves to the sidebar | `pane.focus_left`, `pane.focus_down`, `pane.focus_up`, `pane.focus_right` |
| `<a-n>` and `<a-p>` | go to the next or previous thread | `thread.next`, `thread.prev` |
| `<a-1>` to `<a-9>` | go to tab 1 to 9 | `tab.select_1` to `tab.select_9` |

All other keys go to the program in the active pane.

## The command palette
The command palette shows the commands that you can use now, with their keys.

1. Push the prefix key, then `:`
2. Type a part of the command name, for example `split` or `pane.zoom`
3. Push `<up>` or `<down>` (or `<c-p>`, `<c-n>`) to select a line
4. Push `<cr>` to run the command; `<esc>` closes the palette

The palette does not show commands that do nothing now.
For example, `devvm.fetch` shows only for a DevVM thread, and `tab.next` shows only for a thread with 2 or more tabs.

All ways to start a command go to the same command table:

```mermaid
flowchart LR
    prefix["prefix key, then a key"] --> table["command table"]
    direct["direct key, for example #lt;a-h#gt;"] --> table
    sidebar["key in the sidebar"] --> table
    palette["command palette"] --> table
    mouse["mouse button or right-click menu"] --> table
    config["[keys] in config.toml"] -. changes the keys .-> table
    table --> action["roboport does the command"]
```

## The sidebar
Move to the sidebar with `<a-h>` from the leftmost pane, or with the prefix key and `e`.

The thread commands act on the thread of the selected row, not on the open thread.
On a project row, the thread commands do nothing.
The letter keys are also the keys of the right-click menu of the row, and they work as capital letters too.
Change these keys in `[keys.sidebar]` (see [configuration](config.md#keys)).

| Key | Action | Command |
|---|---|---|
| `j` or `<down>` | select the next line, project rows included | `sidebar.down` |
| `k` or `<up>` | select the previous line, project rows included | `sidebar.up` |
| `<cr>` or `o` | open the selected thread, or open a "N more..." line, or fold a project | `sidebar.open` |
| `<space>`, `<tab>` or `f` | fold or unfold the selected project, or the helper threads of the selected thread | `sidebar.fold` |
| `l`, `<right>` or `<esc>` | go back to the panes | `sidebar.leave` |
| `c` or `n` | open the composer | `thread.new` |
| `/` | find a thread by name | `thread.find` |
| `r` | rename the thread | `thread.rename` |
| `d` | mark the thread as done, or remove the mark | `thread.toggle_done` |
| `a` | archive the thread | `thread.archive` |
| `x` | kill the thread (asks first) | `thread.kill` |

A helper thread shows under its parent thread, with tree lines.
A thread is a helper thread when:
- an agent starts it with the [agent API](agent-api.md)
- you or an agent run `roboport new` in a pane of the parent thread (use `--no-parent` to start it at the top level, see [Command line](cli.md#roboport-thread-new))

A helper thread in another project than its parent shows at the top level of its own project.

```text
 roboport
 ├ fix-login ⠋
 │ ├ tests ⠋
 │ └ docs ✓
 └ shell
```

- Projects fold with the `▾` arrow when open and `▸` when folded
- A folded project shows `+N` after its name: the number of thread rows it hides
- A folded project still shows the open thread, and only that one
- A folded parent shows the number of hidden helper threads after its name, for example `fix-login +2`
- A tree goes into the "N more..." line only if all threads in the tree are idle
- If you kill a parent thread, the kill dialog shows how many helper threads the parent has
  - `y` kills only this thread; the helper threads move to the top level of the project
  - `a` kills this thread and all its helper threads
  - Any other key cancels
- The thread finder shows the parent name after the name of a helper thread

## The composer
The composer starts a new thread.
Open the composer with the prefix key and `c`.

The composer has 5 fields:
- **Prompt**: the first message for the agent; leave the field empty to start the agent with no prompt
- **Harness**: the agent program, for example `claude` or `pi`, or `shell` for a plain shell
- **Isolation**: `naked` (on your machine) or `devvm` (in a VM)
- **Dir**: the working folder; the default is the current folder
- **Name**: the thread name; the default comes from the first words of the prompt, and later from the agent title

| Key | Action |
|---|---|
| `tab` or `down` | go to the next field |
| `shift+tab` or `up` | go to the previous field |
| `left` and `right` (or `h`, `l`, `space`) | change the Harness or Isolation value |
| `shift+enter` or `alt+enter` | start a new line in the prompt |
| `ctrl+g` | write the prompt in your `$EDITOR` |
| `enter` | start the thread |
| `esc` | close the composer |

### Find a project folder
Add the folders that hold your projects to `project_dirs` in the [configuration](config.md), for example `~/dev` and `~/docs`.
The Dir field then finds their subfolders by fuzzy match, for example `robo` finds `dev/roboport`.

1. Go to the Dir field
2. Type a part of the project name
   - The first key replaces the default folder
   - A list of matching folders opens below the field
3. Push `up` or `down` (or `ctrl+p`, `ctrl+n`) to select a folder
4. Push `tab` to put the folder in the field, or push `enter` to start the thread in the folder

You can also type a full path, for example `~/dev/roboport`.

The `ctrl+g` editor file is in your private runtime folder, with mode 0600.

## The thread finder
Open the finder with the prefix key and `f`.
Type a part of the thread or project name, then push `enter`.
Push `up` or `down` to select a line.
You can also use `ctrl+p` and `ctrl+n`.

## Mouse
If `mouse` is on in the configuration, you can use the mouse.
The keys do the same work, so the mouse is a second way.
When the pointer is over a part of the IDE, the sidebar footer shows what a click does.

| Where | Mouse action | Key |
|---|---|---|
| Sidebar row | click: open the thread | `<cr>` |
| Sidebar row | right-click: menu with open (o), rename (r), mark done (d), archive (a), delete (x) and fold (f); while the menu is open, push the key of an entry to do it | `o`, `r`, `d`, `a`, `x`, `f` |
| Sidebar row | middle-click: kill the thread (asks first) | `x` |
| Sidebar row | wheel: move the selection | `j`, `k` |
| Project row | click: fold or unfold the project | `<cr>` |
| Project row | right-click: menu with fold (f) | `f` |
| `+` at the right end of a project row | point at the row to show the `+`, then click: open the composer at the folder of the most recent thread in the project | |
| Sidebar edge | drag: change the width | |
| Sidebar edge | double-click: hide the sidebar | `<prefix>b` |
| Strip at the left (sidebar hidden) | click: show the sidebar | `<prefix>b` |
| Line between panes | drag: move the line | `<prefix>H` `<prefix>J` `<prefix>K` `<prefix>L` |
| Tab | click: open; middle-click: close; wheel: next or previous tab; drag: move the tab (a mark shows the place; the move happens when you release the button); `alt` and drag: swap 2 tabs | `<prefix>[` `<prefix>]`, `<prefix>{` `<prefix>}` to move |
| Space after the last tab | point at the first 3 cells to show `+`, then click to open a new tab | `<prefix>t` |
| `...` at the right end of the tab bar | point at it to show the buttons `\|` `-` `z` `x`: split right, split down, zoom, close the active pane | `<prefix>v` `<prefix>s` `<prefix>z` `<prefix>x` |
| Pane | click, drag and wheel: roboport sends them to the program, or scrolls the pane | |
| Popup | click outside: close (not the composer, so your text stays) | `esc` |
| Popup buttons | click: same as the key on the button | |
| Thread finder | click a row: open; wheel or hover: select | `enter`, `up`, `down` |
| Composer | click a field to select it; click a choice to change it | `tab`, `left`, `right` |

Notes:
- The tab bar row is always there when `mouse` is on, so the buttons are always in reach.
- With only 1 tab, the tab bar shows the tab like a window title: its status icon and title, with no number and no highlight.
- The pane buttons show as blocks of color; the button under the pointer gets the accent color. The `+` is plain text in the accent color.
- The pane buttons use only free space in the tab bar; if the tabs fill the bar, there are no pane buttons.
- When you drag a tab, it takes the place of the tab under the pointer, and the tabs between shift; if you hold `alt`, the 2 tabs swap places and the other tabs stay (both tabs get the same bright color, and `>` and `<` marks point from one tab to the other); a drag past the end of the tab bar moves the tab to the first or last place
- Closing the last tab or the last pane asks first, because that kills the thread.
- The width and the hidden state of the sidebar are kept in `ui.toml` in the state folder (see [configuration](config.md)), with the last project for the [project view](#project-view).
- While the approval band shows, the mouse does nothing, so no click can approve a request.
- With `mouse` off, the IDE does not capture the mouse, and the terminal does the selection.

```mermaid
flowchart LR
    click["click or drag"] --> part{"Part of the IDE?"}
    part -->|"sidebar, tab bar, line, popup"| ide["the IDE does the action"]
    part -->|"inside a pane"| prog["the program gets the mouse event, or the pane scrolls"]
```

## Notifications
When an agent waits for your input, roboport shows a message in the sidebar footer.
If the sidebar is hidden, the message shows at the bottom right of the panes.
roboport also sends a desktop notification with `notify-send`, if `notifications` is on.

- The notification text gives the reason, for example "asks a question" or "needs a permission decision"
- roboport sends no notification for the thread that you look at
- When an agent marks its thread as done and gives a recap, roboport sends a notification with the recap text; a mark with no recap sends none
- You can click the notification to show its thread in the IDE (see below)
- While an IDE is open, the IDE sends the notifications
- While no IDE is open, the runner sends the notifications, so agents that work in the background can still call you

A click on a notification from the IDE shows its thread in the IDE.

- The click runs the action `default` of the notification, with the text "Open"
- Your notification daemon must run `default` on a click, and your `notify-send` must be version 0.8 or newer
- See "Setup by daemon" below for the click setting of each daemon
- A notification from the runner (no IDE open) has no action, so a click does nothing
- With an old `notify-send`, the notification shows without the action

### Setup by daemon
| Daemon | Click setting | Status |
|---|---|---|
| dunst | Set `mouse_left_click = do_action, close_current` in `dunstrc` | From the dunst 1.13.2 man page, not tested with a real click |
| mako | None, the default left click runs the default action (`on-button-left=invoke-default-action`) | From the mako man page, not tested |
| swaync | None, a left click runs the default action | From the swaync man page, not tested |
| GNOME Shell | Not checked | Not checked |

- dunst: the default is `mouse_left_click = close_current`, which only closes the notification and runs no action
- dunst: the default middle click is `do_action, close_current`, so a middle click works with no setting
- dunst: `do_action` runs the action that `action_name` names, and its default is `default`, the name that roboport uses
- If a click does nothing, the notification still shows and the IDE stays the same

## Terminal title
The IDE sets the title of the terminal window or tab, if `set_title` is on.

- The title is `roboport`, then the number of waiting threads in brackets, then the title of the active pane
- Example: `roboport (2 waiting) - fix the login bug`
- The title changes when a thread starts or stops to wait, or when the pane title changes
- After you close the IDE, the terminal gets its old title back
- roboport removes control characters from the pane title and cuts the title at 60 characters
- The title shows in the IDE only; `roboport attach` does not set the title

Some terminals do not restore the old title.

## Approvals
An agent in a DevVM can ask for a helper thread with more access than its own (see [Agent API](agent-api.md)).
Then the IDE shows the approval band at the bottom of the screen:
- The band is separate from all panes, so only the IDE can draw the band or change its text
- Lines that start with `+` show the access that the asking thread does not have
- All other parts of the screen are dim, and all keys go to the band
- `y` approves; `n` or `Esc` denies; the keys work 1 second after the band shows
- With no answer in 5 minutes, roboport denies the request

## Links
A program can show links (OSC 8), for example `ls --hyperlink` or links in Claude output.

- roboport sends a link to your terminal only if the link starts with `http://`, `https://` or `mailto:`
- If you point at a link, your terminal shows the real address, so check the address before you open the link
- To open a link, push `ctrl` and click the link; roboport opens the link with `xdg-open`

## Images
A program can show images with the kitty graphics protocol, for example `kitten icat`, `chafa -f kitty` or `yazi`.

- Your real terminal must support kitty images, for example kitty, ghostty or WezTerm
    - roboport asks your terminal when the IDE starts
    - If your terminal has no support, programs in the panes get no answer to their image query, so they use text
    - Inside tmux or a similar program the query gets no answer, so images are off
- An image scrolls with the text, is cut at the edge of the pane, and goes away when the program clears the cells
- Images are under the text; a popup that has a background covers them, and roboport hides all images while a popup or the prefix help is open
- These parts of the protocol work:
    - direct data (`t=d`) in PNG, RGB and RGBA format, also in chunks
    - transmit (`a=t`), transmit and show (`a=T`), show (`a=p`), query (`a=q`) and delete (`a=d`, with `a`, `A`, `i` and `I`)
    - the size keys `c` and `r`, and the cursor key `C`
- These parts do not work: files and shared memory (`t=f`, `t=t`, `t=s`), compression, animation and unicode placeholders (`U=1`)
    - roboport answers with an error, so the program can use another way
- A placement with `C=1` (cursor stays) is fixed at a place on the screen, for example the images of Neovim 0.13
    - It changes no cell, and it uses the `z` key of the program
    - It ends when the program deletes it, or when the program enters or leaves the alternate screen
- The keys for crops (`x`, `y`, `w`, `h`) are ignored; `z` works only with `C=1`
- The size of a cell in pixels is read when the IDE starts; if you change the font size, start the IDE again
- If a program gives only the width (`c`) or only the height (`r`), roboport tells your terminal only that size, so the image keeps its exact aspect
- Limits for each pane; the oldest images go first:
    - up to 256 images, and up to 64 MiB of image data (each image counts as at least 4 KiB)
    - up to 256 MiB of pixels after decode
- A PNG can have up to 64 MiB of pixels after decode, for example 4096 x 4096
- When you go to another thread, your terminal frees the images of the thread that you left
- Text copy and `roboport thread capture` show an image as blank cells

## Clipboard
Copy and paste work in naked threads and in DevVM threads.

- A program can copy text to your clipboard (OSC 52), for example `/copy` in Claude
    - The sidebar footer shows "copied N characters" after each copy
- Paste with the paste key of your terminal, for example `ctrl+shift+v`
- roboport blocks all clipboard reads by programs, so a program cannot read your clipboard

A DevVM has no clipboard of its own, so roboport reads your host clipboard for `ctrl+v` in a DevVM pane:
- Text in the clipboard goes into the pane as a paste
- An image (PNG) goes into the VM as a file in `~/.cache/roboport/`, and roboport pastes the file path
    - Claude reads the path as an attached image
- If the clipboard is empty, `ctrl+v` goes to the program as a usual key

roboport reads the clipboard with `wl-paste` on Wayland and with `xclip` on X11.
roboport reads the clipboard only after you push `ctrl+v`, so the VM never reads your clipboard by itself.

A program in a DevVM can put a harmful command into your clipboard.
Read the text before you paste text that an agent copied.
To block copies from DevVMs, set `clipboard_write = false` in the `[devvm]` table of the [configuration](config.md#devvm).

## Project view
`roboport project` opens the IDE for 1 project only.
Use it when you work on 1 repository and do not want to see the threads of other repositories.

```bash
roboport project              # the project of the current folder
roboport project attach api   # the project "api"
roboport p                    # short form
```

roboport finds the project in the order that follows:
1. The name that you give, for example `api`
2. The git repository of the current folder; this works also when the project has no threads yet
3. The project of the thread that the IDE showed last, if that project still has threads

If roboport finds no project, the command stops with an error. Run `roboport project ls` to see the names.
A project name is the name of the git repository folder, or `~` for threads outside a git repository.

The project view is the same IDE, with these changes:
- The sidebar, the thread finder and the next and previous thread keys show only the threads of the project
- The first sidebar row shows the project name, with no fold arrow; the row does not fold and has no menu
- The terminal title starts with `roboport: NAME`
- The composer starts threads only in a folder of the project; for a folder of another project it shows `folder is in project X, not NAME`
- The project list in the Dir field of the composer shows only the folders of the project
- The popup for saved threads does not show; use the full IDE or `roboport thread restore`
- The [approval band](#approvals) shows the requests of all projects, so an agent of another project never waits with no prompt
- Desktop notifications come for all projects, because the runner sends none while an IDE is open
  - A click on a notification of another project shows only `thread X is in project Y` in the footer

```mermaid
flowchart TD
    cmd["roboport project [NAME]"] --> name{"NAME given?"}
    name -- yes --> known{"NAME has threads, or is the project of this folder?"}
    known -- yes --> view["project view of NAME"]
    known -- no --> err["error: see roboport project ls"]
    name -- no --> repo{"current folder in a git repository?"}
    repo -- yes --> viewr["project view of that repository"]
    repo -- no --> last{"last project of the IDE still has threads?"}
    last -- yes --> viewl["project view of that project"]
    last -- no --> err
```

The IDE keeps the last project in `ui.toml` in the state folder, with the sidebar state.
The full IDE and the project view both change it.

## Full-screen attach
`roboport attach` shows one thread full screen, with no sidebar.
The prefix keys work in the same way.
Push the prefix key and `d` to detach.

## Colors and keys
- The 16 basic colors come from your terminal theme, so roboport looks like your terminal
- When a program asks for the terminal colors, roboport gives the colors of your real terminal
- roboport passes the kitty keyboard protocol to programs, so keys like `shift+enter` reach `claude`
