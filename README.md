# roboport
<p align="center">
  <img src="https://wiki.factorio.com/images/Automated_construction_concrete.gif" alt="A swarm of Factorio construction bots at work" width="480">
  <br>
</p>

roboport is a terminal multiplexer for coding agents, similar to tmux.
Sessions run on the host or in a microVM.

## Features
- Sessions stay in a background runner
  - Close the IDE and attach again later
- Sidebar with projects and sessions
- Tabs and split panes
- Status for each session: working, waiting, idle or exited
- Desktop notification when an agent waits for input
- DevVM sessions, with one microVM for each session
  - The VM gets a copy of the repo and no other host files
  - The VM can reach only the domains on an allowlist
- Secrets encrypted with `systemd-creds`
- GitHub token swap
  - The VM gets a placeholder token
  - A proxy on the host adds the real token
- Terminal colors and the kitty keyboard protocol pass through to the programs

## The IDE
![The IDE screen, with the sidebar, the tab bar, 2 panes, the prefix menu and the status line](docs/img/ide-screen.svg)

## How it works
```mermaid
flowchart LR
    ide["IDE / CLI"] --> runner["runner (background)"]
    runner --> naked["naked sessions<br/>on your machine"]
    runner --> vm["DevVM sessions<br/>one microVM each"]
    vm -- "allowed domains only" --> proxy["egress proxy"]
    vm -- "roboport fetch" --> repo["your repo"]
```

- The runner owns all terminals
- The IDE and the CLI are clients of the runner
- A DevVM is a Cloud Hypervisor microVM in a rootless podman container
- The VM has no network card, only the proxy
- `roboport fetch` copies the committed work of the agent into your repo

## Requirements
- Linux and a Rust toolchain
- A true-color terminal: kitty, ghostty, foot or WezTerm all work
- Rootless podman and `/dev/kvm`, for DevVM sessions only

## Quick start
```bash
cargo build --release
./target/release/roboport
```

- `ctrl+space` then `c`: new session
- `ctrl+space` then `?`: all keys

## Common commands
| Command | Action |
|---|---|
| `roboport` | open the IDE |
| `roboport new "fix the bug"` | start `claude` with a prompt |
| `roboport new -s` | start a shell |
| `roboport ls` | list the sessions |
| `roboport attach 3` | show session 3 full screen |
| `roboport kill 3` | stop session 3 |
| `roboport runner stop` | stop the runner and all sessions |

## Agents in a DevVM
One-time setup:

```bash
devvm/build-images.sh
claude setup-token
roboport secret set claude
```

Start an agent in a VM, then copy its branch into your repo:

```bash
roboport new --vm "update the dependencies"
roboport fetch "update the dependencies"
```

More in [DevVM sessions](docs/devvm.md).

## Status
roboport is a personal project at an early stage.
- Done: runner, IDE, CLI, naked sessions, DevVM sessions on the local machine
- Not built: remote runners over SSH, an agent API to start sessions, a web UI
- Not tested: a real Claude login and a real `git push` from a DevVM

## Documentation
- [First steps](docs/getting-started.md)
- [The IDE](docs/ide.md)
- [DevVM sessions](docs/devvm.md)
- [Security model](docs/security.md)
- [All documentation](docs/README.md)

## License
[0BSD](LICENSE)

---

<sub>
The image comes from the <a href="https://wiki.factorio.com/File:Automated_construction_concrete.gif">Factorio Wiki</a>.
Factorio and its art are &copy; Wube Software.
The README links to the image and has no copy of the image.
The roboport project has no connection to Wube Software.
</sub>
