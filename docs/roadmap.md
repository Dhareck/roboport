# Roadmap
This page shows where roboport is going.
The open issues on GitHub hold the details of each planned change.
The order of the later phases can change.

```mermaid
flowchart LR
    p0["Phase 0<br/>Foundation"] --> p1["Phase 1<br/>Daily comfort<br/>(v1.1)"]
    p1 --> p2["Phase 2<br/>Trust and continuity<br/>(v1.2)"]
    p2 --> p3["Phase 3<br/>Sidebar and tabs<br/>(v1.3)"]
    p3 --> p4["Phase 4<br/>Extend and configure<br/>(v1.4)"]
    p4 --> p5["Phase 5<br/>Reach<br/>(v2)"]
    p5 --> p6["Phase 6<br/>Platform<br/>(later)"]
```

## Aim
- Run many coding agents at the same time
- See at once which agent needs you
- Keep the agents away from your files and secrets if you want that

## Phase 0: Foundation (done)
- The runner, the protocol and the terminal emulation
- The IDE: sidebar, tabs, splits, composer and thread finder
- The CLI: `new`, `attach`, `ls`, `kill`, `capture`, `send` and `runner`
- DevVM threads with a network proxy, stored secrets and `fetch` of the VM branch
- The agent API: helper threads and requests for more access, with an approval band in the IDE
- CI for tests and checks, and the documents in `docs/`

## Phase 1: Daily comfort (v1.1)
Aim: roboport is pleasant for one person on one machine.

Done:
- Zoom the active pane
- Resize panes with the keyboard
- Mouse use: drag split lines and the sidebar edge, hover hints, tab and pane buttons, thread menu, mouse in popups
- Terminal title with the number of waiting threads and the pane title
- A clear message and a one-key replacement for a runner with another protocol version
- A question about helper threads if you kill a parent thread
- Shell completions for the CLI
- All documents pass the style checks
- A real DevVM test of the agent API limits (`devvm/check-agent-limits.sh`)
- A real `git push` check from a DevVM with a real token (`devvm/check-github-push.sh`)

No issue of phase 1 is open. Phase 1 is complete.

Gate for the release: the DevVM checks pass in a real VM.

## Phase 2: Trust and continuity (v1.2)
Aim: an update or a restart does not lose work, and DevVM use feels safe.

Done:
- Threads come back after a runner restart
- A done state and an archive for threads; the archive and the restart use the same saved thread record
- Review a DevVM branch before `fetch`
- Settings for each project for DevVM threads
- Search in the pane scrollback
- Click a notification to open the thread

No issue of phase 2 is open. Phase 2 is complete.

## Phase 3: Sidebar and tabs (v1.3)
Aim: it is fast to move between projects, threads and tabs.

Done:
- Rename "sessions" to "threads" in the code and the documents
- Swap tabs with the keyboard
- Drag tabs to rearrange them
- Support for the pi harness, with its status from OSC 7501
- A plus button to make a new thread in a project
- Support for the kitty image protocol
- Fold projects in the sidebar
- One-key actions when the sidebar has focus, with the prefix `e`
- Right-click menus for threads, tabs and projects, with an archive action
- A project view of the IDE (`roboport project`), and the thread commands in the `roboport thread` group
- `roboport thread archive add` to archive a thread now
- Release checks: limits for images from programs, a PNG decode in the runner, and a move of the v1.2 saved file to its new name

No issue of phase 3 is open. Phase 3 is complete.

## Phase 4: Extend and configure (v1.4)
Aim: you can shape roboport to your own way of work, and agents can use roboport better.

Done:
- A command palette, named commands for all IDE actions, and the `[keys]` table to change the keys (#58)

Planned, with an open issue:
- Fast fill of the composer for a new thread: harness, isolation, runner, folder and name (#37)
- A clear message when the program of a harness is not installed (#67)
- Skills or a similar way to give agents roboport knowledge (#43)
- One agent API for all harnesses (#40, open question)
- Helper threads report back to the parent thread (#77, draft)
- Wait for helper threads with `--wait` or a `wait` command (#78, draft)

Planned, with no issue yet:
- Support for other harnesses: OpenCode, Codex and a custom harness set in the config; you choose the harness in the composer

Notes:
- #77 and #78 extend the agent API, so they follow the decision in #40
- #43 follows #40, because the skill text depends on the agent API
- #67 comes before the new harnesses
- The configuration stays in TOML; a scripting language is not part of this phase

## Phase 5: Reach (v2)
Aim: roboport is useful on more than one machine.
The order of the points below can change.

- Remote runner over SSH; the remote profile and `runner stdio` are the base
- A read-only view of the agent's files in a DevVM
- Raw passthrough for single-pane naked threads

## Phase 6: Platform (later)
Aim: more ways to reach the same runner.

- A libghostty-vt backend, if the present terminal emulation limits the user
- A web UI; the web UI needs a stable protocol and a clear way to sign in first

## Work in all phases
### Protocol
- `Hello` and `Error` stay the first messages with the same fields, so every client can read the answer of every runner
- `PROTOCOL_VERSION` rises when the messages change, and a client with another version gets a clear message
- Possible later step: a new runner that serves older clients

### Security
- Keep the model in [Security model](security.md): the VM boundary, tokens in `systemd-creds`, and approvals for more access
- Review the model again before the SSH and web work, because both add ways to attack roboport

### Quality
- Tests in a real DevVM are manual now
- Move them into CI when a runner with KVM is available

### Documents
- Write in simple technical English, and add a diagram if a diagram helps the reader
- Keep one note for each release

## Risks
- The protocol changes often, and each change needs a restart of the runner; saved threads lower the cost of that restart
- DevVM depends on rootless podman and vsock, so DevVM is the hardest part to test
- Remote and web access raise the cost of a security mistake
