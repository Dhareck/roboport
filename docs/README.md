# roboport documentation
roboport is a terminal multiplexer for coding agents, for example Claude Code, and works like tmux.
Threads continue to run after you close the window, and you can attach to the threads again later.
A thread can run directly on your machine, or in a small virtual machine (a _DevVM_) that keeps the agent away from your files.

The picture shows the main parts:

```mermaid
flowchart LR
    ide["IDE (roboport)"] --> runner
    cli["CLI (roboport new, thread ls, ...)"] --> runner
    runner["runner (background)"] --> naked["naked threads<br/>on your machine"]
    runner --> vm["DevVM threads<br/>each in its own VM"]
```

## Start here
- [First steps](getting-started.md): build roboport and start your first thread in 5 minutes
- [The IDE](ide.md): the full-screen view with the sidebar, panes, tabs and keys
- [DevVM threads](devvm.md): run agents in a VM, get the work back, and configure the network
- [Secrets and tokens](secrets.md): store the Claude and GitHub tokens safely
- [The agent API](agent-api.md): let an agent in a DevVM start helper threads, and approve requests for more access

## Reference
- [The command line](cli.md): every `roboport` command and option
- [Configuration](config.md): every setting in `~/.config/roboport/config.toml`
- [Security model](security.md): what roboport protects, and the limits of the protection
- [Problems and fixes](troubleshooting.md): common problems and the steps to fix them

## For developers
- [Architecture](architecture.md): crates, protocol, data flow, and how to test
- [Roadmap](roadmap.md): what roboport has now, what comes next, and what comes later
- [Demo recordings](../demos/README.md): the tapes that make the GIFs in these docs

## Words used in these documents
- _Thread_: one task, for example one agent; a thread has one or more tabs
- _Tab_: one screen layout in a thread; a tab has one or more panes
- _Pane_: one terminal with one program, for example a shell or `claude`
- _Runner_: the background program that owns all threads; the IDE and the CLI connect to the runner
- _Naked thread_: a thread that runs directly on your machine, as your user
- _DevVM thread_: a thread that runs in its own microVM
- _Harness_: the agent program that a thread starts, for example `claude`
- _Prefix key_: the key that starts a roboport command in the IDE; the default is `<c-space>` (ctrl+space)

A thread holds tabs, and a tab holds panes:

```mermaid
flowchart TD
    thread["thread: fix the login bug"] --> tab1["tab 1"]
    thread --> tab2["tab 2"]
    tab1 --> p1["pane: claude"]
    tab1 --> p2["pane: shell"]
    tab2 --> p3["pane: test watcher"]
```
