# Roadmap
This page shows where roboport is going.
The open issues on GitHub hold the details of each planned change.
The order of the later phases can change.

```mermaid
flowchart LR
    p0["Phase 0<br/>Foundation"] --> p1["Phase 1<br/>Daily comfort<br/>(v1.1)"]
    p1 --> p2["Phase 2<br/>Trust and continuity<br/>(v1.2)"]
    p2 --> p3["Phase 3<br/>Reach<br/>(v2)"]
    p3 --> p4["Phase 4<br/>Platform<br/>(later)"]
```

## Aim
- Run many coding agents at the same time
- See at once which agent needs you
- Keep the agents away from your files and secrets if you want that

## Phase 0: Foundation (done)
- The runner, the protocol and the terminal emulation
- The IDE: sidebar, tabs, splits, composer and session finder
- The CLI: `new`, `attach`, `ls`, `kill`, `capture`, `send` and `runner`
- DevVM sessions with a network proxy, stored secrets and `fetch` of the VM branch
- The agent API: helper sessions and requests for more access, with an approval band in the IDE
- CI for tests and checks, and the documents in `docs/`

## Phase 1: Daily comfort (v1.1)
Aim: roboport is pleasant for one person on one machine.

Done:
- Zoom the active pane
- Resize panes with the keyboard
- Mouse use: drag split lines and the sidebar edge, hover hints, tab and pane buttons, session menu, mouse in popups
- Terminal title with the number of waiting sessions and the pane title
- A clear message and a one-key replacement for a runner with another protocol version
- A question about helper sessions if you kill a parent session
- Shell completions for the CLI
- All documents pass the style checks
- A real DevVM test of the agent API limits (`devvm/check-agent-limits.sh`)
- A real `git push` check from a DevVM with a real token (`devvm/check-github-push.sh`)

No issue of phase 1 is open. Phase 1 is complete.

Gate for the release: the DevVM checks pass in a real VM.

## Phase 2: Trust and continuity (v1.2)
Aim: an update or a restart does not lose work, and DevVM use feels safe.

- Sessions come back after a runner restart (done)
- A done state and an archive for sessions
  - The archive and the restart of sessions use the same saved session record
  - Build them together
- Review a DevVM branch before `fetch`
- Settings for each project for DevVM sessions
- Search in the pane scrollback
- Click a notification to open its session

## Phase 3: Reach (v2)
Aim: roboport is useful on more than one machine.
The order of the points below can change.

- Remote runner over SSH; the remote profile and `runner stdio` are the base
- A read-only view of the agent's files in a DevVM
- Raw passthrough for single-pane naked sessions

## Phase 4: Platform (later)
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
- The protocol changes often, and each change needs a restart of the runner; saved sessions lower the cost of that restart
- DevVM depends on rootless podman and vsock, so DevVM is the hardest part to test
- Remote and web access raise the cost of a security mistake
