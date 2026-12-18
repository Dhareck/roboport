# Demo recordings
This folder holds the tapes that make the GIFs in `docs/img`.
A tape is a script for [VHS](https://github.com/charmbracelet/vhs): VHS runs the script in a real terminal, records the screen and draws a GIF.
The GIFs in the docs are generated, so they never show a real session, a real folder or a secret.

## Files
- `ide.tape`: the script of the IDE demo
- `demo-agent`: the sample harness that the demo runs; it prints a scripted session, so the demo needs no agent install and no API key
- `config.toml`: the roboport config of the demo; it registers the sample harness and a clean shell for the panes
- `generate.sh`: builds roboport, prepares a demo folder, runs VHS and stops the demo runner again

## Make the GIF again
You need VHS, chromium, ttyd, ttyrec, ffmpeg, git and cargo:

```bash
go install github.com/charmbracelet/vhs@latest
```

On Debian or Ubuntu, install the rest with:

```bash
apt install chromium ttyrec ffmpeg
```

ttyd has no package in these releases; get the binary from the [ttyd releases page](https://github.com/tsl0922/ttyd/releases) and put it in your `PATH`.

Then run:

```bash
demos/generate.sh
```

The script writes `docs/img/ide.gif`.
It works in a temp folder, for example `/tmp/roboport-demo`, with its own config, state and runtime dir.
Your own roboport config and threads stay untouched.
The script stops the runner of the demo when it is done.

To watch the demo while it runs, run the tape by hand:

```bash
cd demos
vhs ide.tape
```

## Change the demo
Edit the tape, then run `generate.sh` again.
Some keys of VHS that the tape uses:
- `Type "text"`: type text
- `Enter`, `Tab`, `Escape`: press one key
- `Ctrl+Space`: push the prefix key of roboport
- `Sleep 2`: wait, and keep recording, for 2 seconds
- `Hide` and `Show`: do work outside the recording, for example setup and cleanup

The demo uses the `demo` harness of `config.toml`.
To show another harness, change the Harness field of the composer in the tape: push `tab` to go to the field, then `left` or `right` to pick a value.