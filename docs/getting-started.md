# First steps
The guide shows how to build roboport and how to start your first threads.
The guide takes about 5 minutes, or about 10 minutes with the DevVM part.

## What you need
- Linux
- Rust (stable) and `cargo`
- A terminal with true color, for example kitty, ghostty, foot or alacritty
- For DevVM threads only: rootless podman and `/dev/kvm`

## 1. Build roboport
Run this command in the repository folder:

```bash
cargo build --release
```

The program is `target/release/roboport`.
Put the program in your `PATH`, for example:

```bash
ln -s "$PWD/target/release/roboport" ~/.local/bin/roboport
```

## 2. Open the IDE
Run `roboport` with no arguments:

```bash
roboport
```

- The first `roboport` command starts the runner in the background
- The IDE shows a sidebar on the left and the panes on the right
- The sidebar is empty, because no thread exists yet

## 3. Start a thread
1. Push `<c-space>` (ctrl+space), then push `c`
   - The composer opens
2. Type a prompt for the agent, for example `explain this repo`
3. Push `enter`
   - roboport starts `claude` with your prompt in the current folder

To start a shell instead of an agent, push `tab` to go to the Harness field, then select `shell` with `left` or `right`.

## 4. Learn the 5 most important keys
- `<c-space>` then `?`: show all keys
- `<c-space>` then `f`: find a thread by name
- `<a-h>`, `<a-j>`, `<a-k>`, `<a-l>` (alt+h and so on): move between panes and the sidebar
- `<c-space>` then `v`: split the pane to the right
- `<c-space>` then `q`: close the IDE; the threads continue to run

## 5. Come back later
Run `roboport` again.
All threads are still there, with their screens.

You can also use one thread without the IDE:

```bash
roboport thread ls
roboport attach 3
```

Push `<c-space>` then `d` to detach.

## 6. Start a thread from the command line
```bash
roboport new "add tests for the parser"
roboport new -s
roboport new -d -n review "review the last commit"
```

- The first command starts `claude` with a prompt, and attaches to the thread
- The second command starts a shell
- The third command starts a thread named `review` and does not attach (`-d`)

## 7. Optional: your first DevVM thread
A DevVM thread runs the agent in a microVM, so the agent cannot change your files or reach your network.
Do these steps one time:

```bash
devvm/build-images.sh
roboport devvm build
claude setup-token
roboport secret set claude
```

- The first command builds 2 helper images in podman; your machine gets no new packages
- The second command builds the VM disk image (about 35 seconds)
- The third command is the official Claude Code command, and shows a token
- The fourth command asks for the token and stores the token encrypted

Then start a DevVM thread in a git repository:

```bash
cd ~/dev/my-project
roboport new --vm "fix the failing test"
```

After the agent commits its work, copy its branch into your repo:

```bash
roboport thread fetch "fix the failing test"
git log roboport/fix-the-failing-test-1-a3f9
```

The branch name ends with the thread id and 4 random hex digits, so a new thread never replaces the branch of an earlier one.
`roboport thread fetch` prints the name.

The work with a DevVM thread follows a loop:

```mermaid
flowchart LR
    start["roboport new --vm"] --> work["the agent works"]
    work --> commit["the agent commits"]
    commit --> fetch["roboport thread fetch"]
    fetch --> review["you read the branch"]
    review -- "more work" --> work
    review -- "good" --> merge["git merge"]
```

Read [DevVM threads](devvm.md) for the full guide.

## 8. Stop everything
```bash
roboport runner stop
```

This command stops the runner, all threads and all VMs.
