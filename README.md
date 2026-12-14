# roboport
<p align="center">
  <img src="https://wiki.factorio.com/images/Automated_construction_concrete.gif" alt="A swarm of Factorio construction bots at work" width="480">
  <br>
</p>

roboport is a terminal multiplexer for coding agents, for example Claude Code, and works like tmux.
Run many agents at the same time, see which agent needs you, and keep the risky ones in a microVM.

## Features
- **Sessions that stay:** a background runner keeps all sessions; close the window and attach again later
- **IDE view:** a sidebar with all projects and sessions, tabs, split panes, a fuzzy finder and mouse support
- **Status icons:** each session shows if the agent works, waits for you, is idle or stopped
- **Notifications:** a desktop notification when an agent needs your input
- **DevVM sessions:** an agent can run in its own microVM, with a copy of your repo and no access to your files
- **Network allowlist:** a DevVM can reach only the domains that you allow
- **Safe tokens:** roboport encrypts secrets with your TPM, and the GitHub token never enters the VM
- **Native look:** the colors of your terminal theme, and the kitty keyboard protocol for keys like `shift+enter`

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

- The runner owns all terminals; the IDE and the CLI only connect to the runner
- A DevVM is a Cloud Hypervisor microVM in a rootless podman container, with no network card
- After the agent commits its work, `roboport fetch` copies its branch into your repo

## Requirements
- Linux and a Rust toolchain
- A terminal with true color, for example kitty, ghostty, foot or WezTerm
- For DevVM sessions only: rootless podman and `/dev/kvm`

## Quick start
```bash
cargo build --release
./target/release/roboport
```

Push `ctrl+space`, then `c`, to start your first session.
Push `ctrl+space`, then `?`, to see all keys.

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
Do the setup one time:

```bash
devvm/build-images.sh
claude setup-token
roboport secret set claude
```

Then start an agent in a VM, and get its work back:

```bash
roboport new --vm "update the dependencies"
roboport fetch "update the dependencies"
```

Read [DevVM sessions](docs/devvm.md) for the full guide.

## Status
roboport is a personal project at an early stage.
- **Done:** the runner, the IDE, the CLI, naked sessions, and DevVM sessions on the local machine
- **Not built yet:** remote runners over SSH, an API for agents to start sessions, a web UI
- **Not tested yet:** a real Claude login and a real `git push` from a DevVM

## Documentation
- [First steps](docs/getting-started.md)
- [The IDE](docs/ide.md)
- [DevVM sessions](docs/devvm.md)
- [Security model](docs/security.md)
- [All documentation](docs/README.md)

## License
[0BSD](LICENSE): use the code for any purpose, with no conditions.

---

<sub>
The image comes from the <a href="https://wiki.factorio.com/File:Automated_construction_concrete.gif">Factorio Wiki</a>.
Factorio and its art are &copy; Wube Software.
The README links to the image and has no copy of the image.
The roboport project has no connection to Wube Software.
</sub>
