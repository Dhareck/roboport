# Security model
This page tells what roboport protects, how roboport protects your machine, and where the protection stops.
The main rule: access to the runner is the same as a shell on your machine, because a naked thread is a shell.
So only you can reach the runner, and roboport treats agents in DevVMs as hostile.

## Who can reach the runner
- The runner listens on a Unix socket in `$XDG_RUNTIME_DIR/roboport/` only, with no network port
- The folder has mode 0700 and the socket has mode 0600
- For each connection, the runner checks the user id of the other process, and refuses all other users
- A second runner cannot start on the same socket, because of a lock file

To reach the runner from another machine, a person must connect to your machine with SSH first.
Without an SSH server on your machine, the runner is unreachable from the network.

## Remote access
`roboport runner stdio --profile remote` connects SSH to the runner with fewer rights.
Use the command as a forced command in `~/.ssh/authorized_keys`:

```text
command="roboport runner stdio --profile remote",no-port-forwarding,no-agent-forwarding,no-X11-forwarding,no-pty ssh-ed25519 AAAA...
```

- The `remote` profile can see and start DevVM threads only
- The `remote` profile cannot see, start or control naked threads
- A connection can lower its profile, but never raise the profile

The IDE side of remote runners does not exist yet.

The picture shows who can reach what:

```mermaid
flowchart LR
    you["you (local terminal)"] -- "Unix socket: owner profile" --> runner
    ssh["you over SSH"] -- "forced command: remote profile" --> runner
    other["other users"] -. "refused" .-> runner
    runner --> naked["naked threads"]
    runner --> vms["DevVM threads"]
    ssh -. "no access" .-> naked
    vms -- "vsock: own guest agent only" --> runner
    vms -. "no access" .-> naked
```

## What an agent in a DevVM cannot do
- **Reach your files**: the VM has its own disk; roboport copies in only the repo and the `sync` files
- **Reach your network**: the VM has no network card; the proxy refuses private and local addresses, also through DNS
- **Reach the internet freely**: the proxy allows only the allowlist domains, on ports 443 and 80
- **Hide the destination**: the proxy checks the TLS name and the `Host` header against the allowed domain
  - The proxy refuses Encrypted ClientHello (ECH), because ECH hides the real name; a browser in the VM must turn ECH off
  - The proxy refuses CONNECT to port 80, and refuses a request head with a second `Host` header or a bare CR or LF
- **Get your GitHub token**: the VM has a fake token; the real token stays in the runner
- **Push to other repositories**: the proxy gives the real token only to a push to the thread repository
- **Attack your terminal with a diff**: git runs in the VM, and the runner removes escape sequences, other control characters and characters that hide or reorder text from the diff, once, before any client gets it
  - The number of unfetched commits comes from the VM. Use it as a hint; a VM that lies can make it wrong, but it cannot change your repo
- **Change your repository**: `roboport thread fetch` reads commits only, into a `roboport/` branch, and never runs hooks or settings from the VM
- **Change your config**: config sync goes from your home into the VM only
- **Read your clipboard**: no program can read the clipboard; the IDE reads the clipboard only for your own `ctrl+v` in a DevVM pane
- **Control other threads**: the VM can talk only to its own guest agent, and the runner ignores a message that names a pane of another thread
  - Through the [agent API](agent-api.md), the VM can only start, list and stop its own helper threads
  - The VM can never type into or read another thread
- **Start a naked thread**: the runner refuses the request of a VM, also with your approval
- **Make roboport delete data**: a done mark from a VM is a hint only. It can hide its own thread in the sidebar, but it never starts the archive timer and never stops a thread
  - The archive stops a DevVM thread only after you marked it as done (or a clean fetch did), and after the runner asked the VM again and found no commit that is not fetched and no file that is not committed
  - The answer comes from the VM. A VM that lies can hide work that is not fetched, so the work in that VM is lost when the archive deletes its disk; your repo never changes. Run `roboport thread diff` before you mark a thread as done
- **Widen its own access in a repository file**: roboport reads the per-project DevVM settings (`[project.NAME]`) only from your own config file, never from a file in the repository
  - A remote client cannot use a project that has more access than `[devvm]`
- **Get more access** through a helper: a helper with more domains, ports or secrets than its parent needs your approval in the IDE

## Agent API
An agent in a DevVM can ask the runner for a helper thread with `roboport-agent`.
- The runner finds the asking thread from the VM link that carried the request, never from data in the request
- The runner decodes and checks each request: size limits, name and domain checks, rate limits, a limit on the number of helpers
- Same or less access: the runner starts the helper at once
- More access: an approval band in the IDE, not in any pane; while the band shows, all keys go to the band only
- See [Agent API](agent-api.md)

## Archive records
- The records are in `threads.json` in the state folder, with mode 0600, and only the owner of the runner can list, show, restore or remove them
- The IDE keeps its sidebar state and the last project in `ui.toml` in the same folder, also with mode 0600
- A remote client cannot use the archive: the records have names and folders of naked threads
- The last screen in a record is cleaned of control characters, like all text from panes
- The conversation id in a record comes from a Claude hook in the pane. The runner keeps only a lower case UUID, and passes it as one argument to the harness, never through a shell
- An archive does not store secrets or the files of a thread; it keeps text only

## Layers around the VM
1. The agent runs as the user `agent`, not as root, in the VM
2. The VM is a KVM virtual machine (Cloud Hypervisor, with its own seccomp filters)
3. Cloud Hypervisor runs in a rootless podman container, as your user, not as root
4. The container has no network, no capabilities, a read-only root, a process limit, and `no-new-privileges`
5. SELinux keeps the container in its own label, so the container cannot connect to your processes
6. Each VM gets only its own folder: its disk, its vsock socket and its logs

The same layers as a picture, from the outer layer to the agent:

```mermaid
flowchart TB
    subgraph user["your user, no root"]
        subgraph selinux["SELinux container label"]
            subgraph podman["podman container: no network, no capabilities, read-only"]
                subgraph ch["Cloud Hypervisor with seccomp"]
                    subgraph vm["KVM virtual machine"]
                        agent["agent as user agent (uid 1000)"]
                    end
                end
            end
        end
    end
```

## Terminal output
A program can send control sequences to the terminal, so roboport does not pass program output directly to your terminal.
- A terminal emulator in the runner reads all output, and the IDE draws the result again
- Window titles and notification texts lose their control characters and the characters that hide or reorder text, and have a length limit
- Clipboard reads (OSC 52) get no answer
- Clipboard writes (OSC 52) work only from the focused pane, up to 1 MiB
- Escape strings that are too long are cut, and an oversize screen goes in several updates
- A pane can draw only in its own area
- Images (kitty graphics protocol):
    - A program can send image data only directly, never as a file or shared memory, so it cannot make roboport read a file
    - roboport decodes each PNG with size limits, and encodes the pixels again; your terminal never decodes bytes that came from the program
    - Each pane has limits on the number of images, the bytes and the decoded pixels
    - A pane shows only its own images, also if a program prints the placeholder of an image of another pane

A program can draw a false roboport dialog in its own pane.
The false dialog has no power, because the keys that you push in that pane go only to that program.

## Secrets
- roboport encrypts secrets with `systemd-creds`, with your TPM and the host key
- The runner decrypts a secret when a VM starts, and keeps the value in memory only
- A VM gets secrets as environment variables only, never as files
- See [Secrets and tokens](secrets.md)

## What roboport does not protect
- **Naked threads**: a naked thread runs as your user, with all your rights; use a DevVM for agents that you do not watch
- **Data to allowed domains**: the agent can send its own Claude token, or code from the repo, to an allowed domain
- **Your own user**: a program that runs as you can talk to the runner and can decrypt your secrets
- **The `full` preset**: with `full`, the agent can send data to any public server
- **Your review**: a fetched branch is code that an agent wrote; read the code before you run or merge the code
- **GraphQL**: GitHub GraphQL requests get the real token, because the path does not name a repository; the scope of your token is the limit
- **Logs**: the scrollback and the logs can contain what agents printed, including secrets that an agent printed

## Report a problem
roboport is a personal project.
If you find a security problem, record the steps and the version (`roboport --version`).
