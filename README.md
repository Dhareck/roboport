# roboport
<p align="center">
  <img src="https://wiki.factorio.com/images/Roboport_entity_anim.gif" alt="A Factorio roboport with its robots" width="200">
  <br>
  <sub>The name comes from the roboport in <a href="https://factorio.com">Factorio</a>: a home port for many busy robots.<br>
  <!-- lint-disable wrap-point --><!-- the break is an HTML br tag -->
  Image: <a href="https://wiki.factorio.com/Roboport">Factorio Wiki</a>, &copy; Wube Software, linked and not copied.</sub>
</p>

roboport is a terminal multiplexer for coding agents, for example Claude Code, and works like tmux.
- Sessions continue to run in a background runner after you close the window
- An IDE view shows all sessions in a sidebar, with the status of each agent
- A session can run directly on your machine, or in its own microVM (a _DevVM_) with a network allowlist

## Quick start
```bash
cargo build --release
./target/release/roboport
```

Push `ctrl+space`, then `c`, to start your first session.

## Documentation
- [First steps](docs/getting-started.md)
- [All documentation](docs/README.md)
