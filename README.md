# roboport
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
