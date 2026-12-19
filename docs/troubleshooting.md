# Problems and fixes
Find your problem in the list, then do the steps.
For all problems, the runner log can help: `~/.local/state/roboport/runner.log`.

## General
### `roboport thread ls` prints "runner is not running"
- `roboport thread ls` does not start the runner
- Run `roboport` or `roboport new` to start the runner

### The IDE shows no threads after a restart of the computer or the runner
- The runner and its threads stop when the computer or the runner stops
- The runner writes the thread list to `~/.local/state/roboport/threads.json` every second
- The next time the IDE starts, a popup offers to start the saved threads again; push `r` to restore them
- Without the IDE, run `roboport thread saved` and `roboport thread restore`
- A DevVM thread cannot start again, because the VM disk is gone; the popup shows the branch of the thread, and `roboport thread fetch` cannot reach the VM
- The offer stays in the same file until you restore or dismiss the threads; it keeps the newest 20 threads

### The saved threads of an older roboport do not show
- roboport 1.2 and older called a thread a session and wrote the list to `sessions.json`
- The first runner of a newer roboport renames `sessions.json` to `threads.json`, with the saved threads and the archive records
- If `threads.json` exists already, roboport does not touch `sessions.json`; it shows only the threads in `threads.json`

### The prefix key does nothing
- Your terminal or your desktop can catch `<c-space>` (ctrl+space), for example for an input method
- Set another prefix key in the configuration, for example `prefix = "<c-b>"`, then run `roboport runner stop`

### The IDE stops with "[ui] prefix" or "[keys]" and "vim notation"
- Keys in the configuration use vim notation since roboport 1.4
- Change `prefix = "ctrl+space"` to `prefix = "<c-space>"`, and `"ctrl+b"` to `"<c-b>"`
- `roboport thread send -k` also takes vim notation only: write `-k "<cr>"`, not `-k enter`
- See [Key notation](config.md#key-notation) for all key names

### Colors in a pane look wrong
- Use a terminal with true color
- Start the IDE again, so roboport asks your terminal for its colors again

### Images do not show
- Use a terminal with the kitty graphics protocol, for example kitty, ghostty or WezTerm
- Start the IDE again, so roboport asks your terminal for image support again
- Do not use tmux or screen between the terminal and roboport; they block the query
- See [Images](ide.md#images) for the parts of the protocol that roboport supports

### `shift+enter` does not reach `claude`
- Use a terminal with the kitty keyboard protocol, for example kitty, ghostty, foot or WezTerm

### "The runner is from another roboport version"
- The problem happens after an update: the running runner is older than the `roboport` program
- In the IDE (`roboport`), roboport shows how many threads stop and asks `Stop the old runner now? [y/n]`
  - Push `y` to stop the old runner and start a new one; the threads of the old runner end
  - Push `n` or `Esc` to keep the old runner and leave
- In other commands, run `roboport runner stop`; the next command starts a new runner
- `roboport runner stop` also works with a runner too old to answer; the command sends the runner a stop signal
- If the runner does not stop in 30 seconds, the command stops waiting and shows an error; read the runner log

### A config change has no effect
- The runner reads the configuration at its start
- Run `roboport runner stop`; the next `roboport` command starts the runner with the new configuration

## DevVM threads
### "image localhost/roboport-guest:dev is missing"
- Run `devvm/build-images.sh` in the roboport repository

### The VM does not start
- Make sure that `/dev/kvm` exists and that your user can open the device
- Make sure that rootless podman works: `podman run --rm docker.io/library/alpine:3 true`
- Read `vmm.log` and `console.log` in `~/.local/state/roboport/vms/<vm name>/` while the thread exists

### "no Claude token"
- Run `claude setup-token`, then `roboport secret set claude`
- Start a new DevVM thread; running VMs keep their old environment

### A download in the VM fails
- The allowlist may not contain the domain
- Search the runner log for `egress deny` to see the blocked domain and the reason
- Add the domain to `allow` in `[devvm.network]`, then run `roboport runner stop`

### "IP addresses are not allowed"
- The proxy accepts domain names only; use the domain name of the server

### A domain on the allowlist is still blocked
- The log reason "resolves to a non-public address" means that the domain points to a private or local address
- roboport always blocks a domain name with a private address, so the VM cannot reach your network

### `roboport thread fetch` fails
- The agent must commit its work first; uncommitted changes stay in the VM
- If your current branch on the host is the thread branch, change to another branch first

### The agent needs a file that is not in the VM
- Untracked files do not go into the VM
- Commit the file, or add the file with `git add`, then start a new thread

### `git push` from the VM fails with 403 or "Authentication failed"
- Store a GitHub token with `roboport secret set github`
- Give the token access to the repository, with write access to contents
- The push goes only to the `origin` of the thread repository; a push to another repository gets no token

### The image build fails
- The `setup` script runs with `sh -eu`, so one failed command stops the build
- Run `roboport devvm build` to see the full output

### VM containers remain after a crash
- The next start of the runner removes VM containers and folders that an earlier runner left
- To check, run `podman ps -a --filter label=roboport.runner`
