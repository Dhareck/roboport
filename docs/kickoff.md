> [!NOTE]
> This file is not documentation.
> It is the original prompt that started the roboport project, kept for history.
> Some ideas here changed or are not built; read the [documentation](README.md) for the real behavior.

# Introduction
a multiplexer type of environment for agents, that can run local or remote, isolated (microVM) runners on separate servers.

# Hierarchy
- Project
  - Many sessions (potentially on different runners)
    - Many tabs
      - Many panes

In most cases, a session will only contain one tab with one pane. But not always..
When there is only one, don't show any tabs, outlines etc. (this is just a UI matter).

# Native-ness
- Try to make everything feel as native as possible. 
- Avoid common problems for old multiplexers like tmux, like fucked up themes, special terminal features not working (eg. kitty protocols) etc.
- Working from a remote should feel as smooth as possible.

# Connection
Over SSH?
I'd also like a WebUI to spawn stuff from your phone so idk...
It needs to be very safe in either case

# Language/toolchain
Use rust. Use ratatui for the IDE TUI.
Separate runners and IDE in crates, along with shared stuff.

# Runners
## DevVM feature
- a microVM for one **session** that can:
    - have a lightweight base OS image (eg. Alpine)
    - do credential masking (for now support Claude credential, GH cli token.)
    - run a setup script (cached too for faster starts?)
    - pick what network access the agent can do
    - clone a repo automatically
    - clone your agent config when spawned so that it feels like it's the same machine
## IDE runners
- meant to run on the end user devices (eg. laptop)
- can spawn **sessions** as DevVM or naked (no microVM)
- can also be accessed remotely as long as you have SSH access to that machine
## Remote runners
- the runner is supposed to run as a docker/podman container on a remote server
- ONLY supports microVM (DevVM)

# Agent interaction
Agents should be able to use this to do all sorts of things like creating new panes, spawning other sessions, communicate with other agents etc. just like they can in herdr.
Make sure this doesn't cause any security issues though, like an agent running in a DevVM spawning a new naked shell tab and running any command.

MCP or CLI? TBD

# Configging
TOML

# TUI
## Composer/new tab
a key for making a new tab and a composer key that lets you type a prompt, choose which harness to run, on which runner...
and lets you press ctrl+g to open in your $EDITOR
## Which key
show a whichkey-style menu for keybind discoverability.
## Keyboard and mouse
Everything must be keyboard navigable (and should be the primary access), and should feel familiar for neovim/tiling window manager/tmux/terminal users.
But for convenience's sake, mouse navigability is also nice.
## Herdr-style agent status
make sure that we catch the OSC status codes so that we can show the agnet status, titles, notifications....
