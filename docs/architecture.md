# Architecture
This page is for developers, and for agents that change roboport.
The page tells how the parts fit together, where the code is, and how to test a change.

## Overview
```mermaid
flowchart LR
    client["IDE / CLI"] -- "Unix socket<br/>framed messages" --> runner
    runner -- PTY --> naked["naked panes"]
    subgraph podman["podman container (no network)"]
        ch["Cloud Hypervisor"]
        subgraph vm["VM"]
            guest["guest agent (PID 1)"] --> vmpanes["panes in the VM"]
            port["127.0.0.1:3128"] --> guest
        end
        ch --> vm
    end
    runner -- "podman run" --> ch
    runner <-- "vsock port 1024<br/>framed messages" --> guest
    runner -- "vsock port 1025<br/>dial-back" --> guest
    runner --> proxy["egress proxy"]
    proxy --> internet["allowed domains"]
```

- The runner is the only long-lived process, and owns all threads, terminals and VMs
- The IDE and the CLI are clients; they can disconnect and connect again at any time
- The guest agent is PID 1 in each VM, and starts programs on PTYs for the runner

## Crates
| Crate | Path | Contents |
|---|---|---|
| `roboport-proto` | `crates/proto` | all message types, the frame format, the guest protocol |
| `roboport-core` | `crates/core` | layout tree, configuration, paths, access rules, project detection, secrets |
| `roboport-term` | `crates/term` | PTY start, terminal emulator (alacritty_terminal), key encoding, OSC and status detection |
| `roboport-runner` | `crates/runner` | the runner: threads, panes, rendering, socket server, daemon start |
| `roboport-tui` | `crates/tui` | the IDE and the full-screen attach view (ratatui) |
| `roboport-devvm` | `crates/devvm` | VM start, image build, egress proxy, GitHub token swap, repo copy, config sync |
| `roboport-guest` | `crates/guest` | the static guest agent for the VM |
| `roboport-agent-cli` | `crates/agent-cli` | `roboport-agent`, the static agent API program in the VM |
| `roboport` | `crates/cli` | the `roboport` program and all commands |

## IDE commands
All IDE actions are named commands, for example `pane.split_right`.
- `Command` in `crates/tui/src/commands.rs` gives the id, the title, the group of a help row, and if the key repeats
- `App::run_on` in `crates/tui/src/app/commands.rs` does the work; thread commands get the thread from the caller (the open thread, a sidebar row or a menu)
- `Keymap` in `crates/tui/src/keys.rs` holds the default keys (`DEFAULTS` and `SIDEBAR_DEFAULTS`, in vim notation) and applies `[keys]` and `[keys.sidebar]` from the config; the which-key menu and the help read it
- `KeySpec::parse` reads one key in vim notation, and `KeySpec::label` writes it back the same way
- Mouse buttons, right-click menus and the command palette call the same commands

To add a command: add a variant to `Command` and to `Command::ALL`, give it an id and a title, do its work in `run_on`, and add a default key in `DEFAULTS` or `SIDEBAR_DEFAULTS` if it needs one.
Then add it to the tables in `docs/ide.md`.

## Protocol
- A frame is a 4-byte little-endian length, then a `postcard` payload; the limit is 16 MiB
- `ClientMsg` and `ServerMsg` in `crates/proto/src/lib.rs` are the client protocol
- `HostToGuest` and `GuestToHost` in `crates/proto/src/guest.rs` are the VM protocol
- `AgentRequest` and `AgentReply` in `crates/proto/src/agent.rs` are the agent API; they travel as bytes in `GuestToHost::Agent` and `HostToGuest::AgentReply`
- The first client message must be `Hello`; the runner answers with its version, the profile and the number of threads
- `ServerMsg::Hello`, `ServerMsg::Error` and `ClientMsg::Hello` must stay the first variants with the same fields
  - A client reads the answer to `Hello` from a runner of any version, and shows the user what to do on a version mismatch
  - A test in `crates/proto/src/lib.rs` checks the variant order
- `PROTOCOL_VERSION` changes when the messages change

## Images
The emulator (alacritty_terminal) has no kitty graphics, so `roboport-term` does the work in 3 steps.

```mermaid
flowchart LR
    P[program] -- "APC G ..." --> S[ApcScanner]
    S -- other bytes --> E[emulator]
    S -- command --> I[Images store]
    I -- "placeholder text" --> E
    I -- reply --> P
    R[runner render] -- "ImageData, Placements" --> C[client]
    E -- cells --> R
    C -- "kitty commands" --> T[real terminal]
```

- `ApcScanner` in `crates/term/src/kitty.rs` takes the APC commands out of the output; the emulator never sees them
- `Images` keeps the pixels (PNG or raw) and a list of placements, and handles the commands
- A shown image is a block of placeholder cells in the grid: the char U+10EEEE, the placement id as the fg color, and 4 combining marks for the row and column inside the image (`crates/proto/src/image.rs`)
    - The emulator treats the cells as text, so scrolling, clearing, resize and the alternate screen work with no extra code
    - An old placement that the cells no longer show costs nothing
- A placement with `C=1` has no cells: `ImagePlacement.at` holds its screen position and `z` its z-index, and the client draws it over the pane
- Images are on only when a client says that its terminal supports them: `OuterColors.images` holds the cell size in pixels
    - Without it, `Images` ignores all commands and sends no reply
- A PNG goes through a decoder with limits, and the runner encodes the pixels again (`clean_png`), so the real terminal never decodes bytes from a program
- The runner sends `ServerMsg::ImageData` once for each image and connection, `ServerMsg::Placements` when the list of a pane changes, and `ServerMsg::ImageDrop` when images leave the store
    - The connection, not the view, keeps the image ids that the client has. When the client attaches to another thread, the runner sends `ImageDrop` and an empty `Placements` for the panes of the old thread
    - `ImageData` holds an `Arc`, so the runner copies no pixels while it holds the state lock
- The scanner gives the emulator slices of the output between commands, not copies; when images are off, the output goes to the emulator directly
- The client (`crates/tui/src/images.rs`) finds the placeholder cells after each frame, joins them into blocks, and gives the real terminal one placement for each block, with a crop of the image
    - The client uses a negative z-index, so text and cell backgrounds are over the image

## Saved threads
- `threads.json` in the state folder holds 2 lists: `live`, the threads of the running runner, and `offer`, the threads of earlier runners
  - Each list entry has the name, folder, harness, tab names and, for a DevVM thread, the branch
  - Helper threads and raw commands are not in the lists
  - One write changes both lists, so a crash never shows a thread in both lists or in neither
- The runner writes the file at most every second and only if the live list changed
- `Saved` in `crates/runner/src/saved.rs` holds the lists under one lock; take that lock before the state lock
- A stop writes the live list a last time and freezes it under the same lock, then ends the threads, so the stop does not save an empty list
- A new runner moves the live list into the offer
  - An empty live list never replaces an offer
  - Equal entries show once, and the offer keeps the newest 20 entries
- `ListSaved`, `RestoreSaved` and `DismissSaved` work on the offer; only the owner profile can send them
- A restore starts the harness with its `continue_args`, so the program decides how to continue

## The runner
- `Runner` in `crates/runner/src/state.rs` holds all state in one mutex
  - Lock order: the state lock first, then a pane lock
- Each pane has a `Backend`: `Local` (a PTY on the host) or `Vm` (a program in the thread VM)
- For a local pane, a reader thread feeds the output into the emulator
- For a VM pane, the VM event task feeds the output; the pane id is also the process id in the guest
- After each change, the runner bumps a generation counter; each client connection then sends the changed lines only
- The client with the attach request owns the size of the panes, so 2 clients do not resize in a loop
- The server sends slow replies (for example `Fetch`) from a separate task, so the IDE stays responsive

## Agent status
`roboport-term` reads the pane output and gets the status of the agent from these sources:
- the title: a spinner glyph at the start means working
- OSC 9;4 progress, a bell, and OSC 9, 99 and 777 notifications
- OSC 7701 from the roboport hooks of a harness: the reason of a wait, and the conversation id
- OSC 7501 (Program Status Protocol) from a program that reports its own state, for example pi

After the first OSC 7501 report, the title and the progress no longer change the status, until the program sends `state=clear`.
The pane answers the OSC 7501 query before the device attributes reply, so the program sees the support.

```mermaid
flowchart LR
    out["Pane output"] --> scan["OSC scanner"]
    out --> vt["Emulator: title, bell"]
    scan -->|"OSC 9;4"| tracker["Status tracker"]
    scan -->|"OSC 7701: wait reason"| tracker
    scan -->|"OSC 7501: state, kind"| tracker
    vt --> tracker
    scan -->|"OSC 7701: session id"| saved["Saved thread: resume id"]
    scan -->|"OSC 7501 query"| reply["Reply to the program"]
```

| Harness | Wait reason | Conversation id |
|---|---|---|
| `claude` | Claude Code hooks (`--settings`) write OSC 7701 | the `SessionStart` and `UserPromptSubmit` hooks |
| `pi` | pi writes OSC 7501 itself | a small pi extension (`-e`) writes OSC 7701 on `session_start` |

## A DevVM start, step by step
1. `create_thread` calls `start_vm`, which returns a `VmHandle` at once; messages wait in a queue
2. In parallel, the VM task decrypts the secrets, makes the git bundle, and collects the sync files
3. The VM task builds or reuses the image, then copies the image for the thread (a reflink copy on btrfs)
4. podman starts Cloud Hypervisor; the runner connects to the guest agent on vsock port 1024
5. The runner writes the files into the VM, runs the CA setup and the repo setup, and waits for their end
6. The runner sends the queued `Exec` messages; each `Exec` gets the secret variables

## The egress path
- SELinux does not let a container connect to a socket of a host process
- So the VM never connects to the host; the host always connects into the VM:
  1. A program in the VM connects to `127.0.0.1:3128`
  2. The guest agent sends `ProxyOpen { id }` on the control link; the id is random
  3. The runner connects to vsock port 1025 and writes the 8-byte id
  4. The guest agent joins the 2 streams; the runner gives its side to `proxy::handle`
```mermaid
sequenceDiagram
    participant P as program in the VM
    participant G as guest agent
    participant R as runner
    participant X as egress proxy
    P->>G: connect to 127.0.0.1:3128
    G->>R: ProxyOpen { id } (control link, port 1024)
    R->>G: connect to vsock port 1025, write the 8-byte id
    G-->>P: join the 2 streams
    R->>X: proxy::handle(stream)
    P->>X: CONNECT host:443
    X->>X: check the allowlist, port, address and SNI
    X-->>P: tunnel, or refuse
```

- `proxy::Policy` holds the allowlist; `github::Mitm` handles `github.com` and `api.github.com`

## The agent API path
1. `roboport-agent` writes 1 frame to `/run/roboport/agent.sock` in the VM
2. The guest agent sends the bytes as `GuestToHost::Agent { id, data }`, without decoding
3. `route_vm_events` gives the bytes to `Runner::agent_request` with the thread id of that VM link
4. `crates/runner/src/agent.rs` decodes with `from_payload` (16 KiB limit, no extra bytes) and checks the fields in `plan_child`
5. `policy::widening` in `crates/core/src/policy.rs` lists the access that the parent does not have
6. Empty list: `create_inner` starts the helper; else the runner sends `ServerMsg::Approval` to subscribed owner clients and waits for `ClientMsg::Approve`
7. The runner sends `HostToGuest::AgentReply`; the guest agent writes the bytes back to `roboport-agent`

- Each DevVM thread has its own `Access` (network, secrets, GitHub); `start_vm` puts the `Access` into the VM config
- The IDE draws the approval band in `Areas::approval`, below all other areas; see `crates/tui/src/app.rs`

## Repo copy and fetch
- `repo::prepare` makes `git bundle create HEAD --branches --tags` and `git diff HEAD --binary` on the host
- The VM clones the bundle, applies the patch, sets `origin` and the git identity, and makes the thread branch
- `repo::fetch_back` makes a bundle of the thread branch in the VM, reads the bundle with `ReadFile`, and runs `git fetch` on the host
- The host never runs git in a folder that the VM can write

```mermaid
sequenceDiagram
    participant H as host repo
    participant R as runner
    participant G as VM
    R->>H: git bundle create, git diff HEAD --binary
    R->>G: WriteFile (bundle and patch)
    G->>G: clone, apply patch, set origin, make branch roboport/name-id
    Note over G: the agent works and commits
    R->>G: Exec git bundle create (thread branch)
    G-->>R: ReadFile (bundle)
    R->>H: git fetch with fsckObjects into roboport/name-id
```

## Build and test
```bash
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all
```

- `rustfmt.toml` sets 120 columns
- The guest agent and `roboport-agent` must build for `x86_64-unknown-linux-musl` with static linking; `devvm/guest.Containerfile` does the build in podman

## Test with a separate runner
Use a separate runner, so tests do not touch your own threads:

```bash
export ROBOPORT_RUNTIME_DIR=/tmp/rp-test/rt XDG_STATE_HOME=/tmp/rp-test/state
mkdir -p /tmp/rp-test/rt && chmod 700 /tmp/rp-test/rt
roboport new -s -d -n t1
roboport thread send t1 "echo hello" -k "<cr>"
roboport thread capture t1
roboport runner stop
```

- Do not change `XDG_DATA_HOME` or `XDG_RUNTIME_DIR` for DevVM tests, because podman uses these variables for its own storage
- To test the IDE without a person, run the IDE in a pane, then use `send` and `capture` on that pane
- `cargo run -p roboport-devvm --example guest_exec -- <vsock socket> <command>` runs one command in a VM by hand

## Pinned downloads
- Cloud Hypervisor v55.0 and the guest kernel 7.2.8 come from GitHub releases
- `devvm/vmm.Containerfile` pins both files by SHA-256, so a changed file stops the build
