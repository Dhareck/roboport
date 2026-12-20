# Other versions of the start screen
This branch keeps 2 more versions of the start screen. The version in `crates/tui/src/splash.rs` is the 3D drone port.

| Version | Look | Smallest pane area for the art |
|---|---|---|
| `braille3d` | a 3D drone hub drawn with braille dots | 34x16 |
| `unicode2d` | a flat drone hub drawn with block characters, with a different picture for each size | 47x18 |

Each folder holds a `splash.rs` and a `preview.gif`.

## Use a version
1. Copy the `splash.rs` of the version to `crates/tui/src/splash.rs`.
2. Run `cargo test -p roboport-tui --locked`.

Each file has the same `pick` and `draw` functions, so no other file changes.

When these files were saved, each one passed `cargo fmt --all --check`, `cargo clippy -p roboport-tui --all-targets --locked -- -D warnings` and `cargo test -p roboport-tui --locked` in place of `crates/tui/src/splash.rs`.

The section "Start screen" in `docs/ide.md` and the color table in `docs/config.md` describe the 3D drone port. If you use a different version, update the two files.
