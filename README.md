# roboport
<p align="center">
  <img src="https://wiki.factorio.com/images/Automated_construction_concrete.gif" alt="A swarm of Factorio construction bots at work" width="480">
  <br>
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

## License
[0BSD](LICENSE): use the code for any purpose, with no conditions.

---

<sub>
The image comes from the <a href="https://wiki.factorio.com/File:Automated_construction_concrete.gif">Factorio Wiki</a>.
Factorio and its art are &copy; Wube Software.
The README links to the image and has no copy of the image.
The roboport project has no connection to Wube Software.
</sub>
