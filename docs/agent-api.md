# Agent API
An agent in a DevVM can ask roboport for some actions with the program `roboport-agent`.
For example, the agent can start a helper thread: a new DevVM with a second agent that writes the tests.
This page tells what an agent can ask for, which requests need your approval, and the limits.

## What an agent can do
Each DevVM has `roboport-agent` in `/usr/local/bin`.

| Command | What it does |
|---|---|
| `roboport-agent whoami` | shows the thread id, the name and the access of this thread |
| `roboport-agent new [options] [PROMPT]` | starts a helper thread in a new DevVM |
| `roboport-agent ls` | lists the threads that this thread started |
| `roboport-agent kill ID` | stops a thread that this thread started |
| `roboport-agent done [--recap TEXT]` | tells roboport that the work of this thread is done; see [below](#tell-roboport-that-the-work-is-done) |

Options of `new`:

| Option | Meaning |
|---|---|
| `--name NAME` | the thread name; the default is `helper` |
| `--harness NAME` | a harness from your config, for example `claude`; without this option the thread runs a shell |
| `PROMPT` | the first prompt for the harness |
| `--allow DOMAIN` | add a domain to the network access of this thread |
| `--preset NAME` | add a network preset (`agent`, `github`, `registries`, `full`) |
| `--port PORT` | add a port |
| `--net-reset` | start from no network access, then add with `--allow`, `--preset` and `--port` |
| `--secret VAR` | give only this secret, by its variable name (see `whoami`); use the option again for more secrets |
| `--no-secrets` | give no secrets |
| `--github`, `--no-github` | give the GitHub token swap, or not |

Without network or secret options, the helper gets the same access as the thread that starts the helper.

Exit codes: 0 for success, 1 for an error, 2 when roboport or you deny the request.

A request that needs your approval makes `roboport-agent new` wait. After 1.5 seconds, the program tells the agent that the request waits for you.

Examples, in the VM:

```bash
roboport-agent new --harness claude --name tests "write tests for src/parser.rs"
roboport-agent new --no-github --no-secrets --name sandbox
roboport-agent new --allow pypi.org --harness claude "update the Python dependencies"
roboport-agent new --harness pi --name docs "update the docs for the new flag"
```

The helper shows in the IDE sidebar under its parent thread.
The helper works on a copy of the same repository, on its own branch.
The agent cannot choose a folder on your machine.

## Tell roboport that the work is done
`roboport-agent done` marks the thread of the agent as done.
The thread goes into the "N more..." line of the IDE at once.
With `--recap "text"` the agent gives a short text; roboport shows it in a notification and in the footer of the IDE.

```bash
roboport-agent done --recap "all tests pass, branch is committed"
```

- The mark is a hint only. The runner never stops a thread and never deletes data because of it
- A hint never starts the archive timer; only a mark that you make, or the mark after a clean fetch, can lead to an archive (see [Done threads and the archive](ide.md#done-threads-and-the-archive))
- The request acts on the thread of the VM link only, and counts in the rate limit
- The runner removes control characters from the recap and cuts it at 200 characters
- Any new input from you, or new work of the agent, removes the mark
- The `roboport-agent` program is in the VM image: run `roboport devvm build` again to get the `done` command in your VMs

Nothing calls `done` by itself: tell the agent when to call it.
For example, put this in your `CLAUDE.md` (roboport syncs it into DevVMs with the `sync` list):

```text
When the task is finished and the work is committed, run `roboport-agent done --recap "what you did"`
in a DevVM, or `roboport done --recap "what you did"` on the host.
```

### On the host
A naked thread has no `roboport-agent`: that program talks to the VM link, which exists only in a DevVM.
A program on the host runs as you, so it uses the normal command `roboport done` with no target.
The command reads `$ROBOPORT_THREAD` and marks its own thread, as a hint of the agent.

A Claude Code hook is optional. A `Stop` hook runs at the end of each reply, so it marks the thread as done after every reply.
Add it to your own Claude settings only if you want that:

```json
{ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "roboport done" }] }] } }
```

A hook can also print the code `roboport;done` (OSC 7701) to the pane: `printf '\033]7701;roboport;done\007' > "$ROBOPORT_TTY"`.
roboport adds no `done` hook by itself.

## The rule: same or less access
roboport compares the access of the new thread with the access of the thread that asks:

- **Network**: each domain of the new thread must be on the allowlist of the asking thread;
  a `*.example.com` entry covers its subdomains; `full` covers all domains
- **Ports**: each port must be a port of the asking thread
- **Secrets**: each secret must be a secret of the asking thread, with the same variable name
- **GitHub**: the new thread can have the GitHub token swap only if the asking thread has the token swap

```mermaid
flowchart TD
    req["roboport-agent new"] --> naked{"naked thread?"}
    naked -- yes --> refuse["refused, no prompt"]
    naked -- no --> limits{"limits OK?<br/>size, rate, number of helpers"}
    limits -- no --> refuse
    limits -- yes --> same{"same or less access?"}
    same -- yes --> start["roboport starts the helper"]
    same -- no --> prompt["approval prompt in the IDE"]
    prompt -- "y" --> start
    prompt -- "n, Esc or 5 minutes" --> deny["denied"]
```

Requests that roboport always refuses, also with your approval:
- a naked thread, which runs directly on your machine
- input into another thread, or the screen of another thread; the API has no command for input or screens
- a thread that this thread did not start, for `kill`

## The approval prompt
A request for more access shows a band at the bottom of the IDE:

- The band is not in any pane; a program in a pane can draw only in its own pane, so no program can draw the band
- The band has a double border in the attention color, and the title "roboport: approval"
- The runner writes all text in the band from the checked request:
  the asking thread, its access, the access of the new thread, and the first part of the prompt
- Lines that start with `+` show the access that the asking thread does not have
- While the band shows, all other parts of the screen are dim, and all keys and mouse events go to the band only
- `y` approves; `n` or `Esc` denies; other keys have no effect
- The keys have no effect for 1 second after the band shows, so a key that you typed for a pane does not approve
- With no answer in 5 minutes, roboport denies the request
- With more than 1 request, the band shows them one at a time
- With no IDE open, roboport sends a desktop notification; the band shows after you open the IDE

An agent can draw a false approval dialog in its own pane.
That dialog has no power: the keys that you push there go only to that agent.
Trust only the band at the bottom of the screen; no pane can draw there.

## Limits
- One request is at most 16 KiB; names at most 64 characters; prompts at most 8 KiB
- At most 32 domains, 8 ports and 16 secrets in one request; domains must be plain names or `*.name`, not IP addresses
- Each thread can send 5 requests at once, then 1 request each 3 seconds
- Each thread can have at most 4 helpers at a time, and helpers can go at most 3 levels deep
- Each thread can have at most 1 open approval
- The guest agent accepts at most 4 open requests at a time

## How it works
```mermaid
sequenceDiagram
    participant A as roboport-agent
    participant G as guest agent (PID 1)
    participant R as runner
    participant I as IDE
    A->>G: request on /run/roboport/agent.sock
    G->>R: Agent { id, bytes } on the VM link (vsock)
    R->>R: find the thread from the VM link, decode and check the request
    alt same or less access
        R->>R: start the helper
    else more access
        R->>I: approval prompt
        I->>R: approve or deny
    end
    R->>G: AgentReply { id, bytes }
    G->>A: the answer
```

- Each VM has its own link to the runner; the runner knows the asking thread from the link, never from data in the request
- The guest agent does not decode the request; only the runner does, because roboport treats all data from a VM as hostile
- The runner refuses a request with a bad format, extra bytes or values that exceed the limits
