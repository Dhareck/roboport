# Agent API
An agent in a DevVM can ask roboport for some actions with the program `roboport-agent`.
For example, the agent can start a helper session: a new DevVM with a second agent that writes the tests.
This page tells what an agent can ask for, which requests need your approval, and the limits.

## What an agent can do
Each DevVM has `roboport-agent` in `/usr/local/bin`.

| Command | What it does |
|---|---|
| `roboport-agent whoami` | shows the session id, the name and the access of this session |
| `roboport-agent new [options] [PROMPT]` | starts a helper session in a new DevVM |
| `roboport-agent ls` | lists the sessions that this session started |
| `roboport-agent kill ID` | stops a session that this session started |

Options of `new`:

| Option | Meaning |
|---|---|
| `--name NAME` | the session name; the default is `helper` |
| `--harness NAME` | a harness from your config, for example `claude`; without this option the session runs a shell |
| `PROMPT` | the first prompt for the harness |
| `--allow DOMAIN` | add a domain to the network access of this session |
| `--preset NAME` | add a network preset (`agent`, `github`, `registries`, `full`) |
| `--port PORT` | add a port |
| `--net-reset` | start from no network access, then add with `--allow`, `--preset` and `--port` |
| `--secret VAR` | give only this secret, by its variable name (see `whoami`); use the option again for more secrets |
| `--no-secrets` | give no secrets |
| `--github`, `--no-github` | give the GitHub token swap, or not |

Without network or secret options, the helper gets the same access as the session that starts the helper.

Exit codes: 0 for success, 1 for an error, 2 when roboport or you deny the request.

A request that needs your approval makes `roboport-agent new` wait. After 1.5 seconds, the program tells the agent that the request waits for you.

Examples, in the VM:

```bash
roboport-agent new --harness claude --name tests "write tests for src/parser.rs"
roboport-agent new --no-github --no-secrets --name sandbox
roboport-agent new --allow pypi.org --harness claude "update the Python dependencies"
```

The helper shows in the IDE sidebar under its parent session.
The helper works on a copy of the same repository, on its own branch.
The agent cannot choose a folder on your machine.

## The rule: same or less access
roboport compares the access of the new session with the access of the session that asks:

- **Network**: each domain of the new session must be on the allowlist of the asking session;
  a `*.example.com` entry covers its subdomains; `full` covers all domains
- **Ports**: each port must be a port of the asking session
- **Secrets**: each secret must be a secret of the asking session, with the same variable name
- **GitHub**: the new session can have the GitHub token swap only if the asking session has the token swap

```mermaid
flowchart TD
    req["roboport-agent new"] --> naked{"naked session?"}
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
- a naked session, which runs directly on your machine
- input into another session, or the screen of another session; the API has no command for input or screens
- a session that this session did not start, for `kill`

## The approval prompt
A request for more access shows a band at the bottom of the IDE:

- The band is not in any pane; a program in a pane can draw only in its own pane, so no program can draw the band
- The band has a double border in the attention color, and the title "roboport: approval"
- The runner writes all text in the band from the checked request:
  the asking session, its access, the access of the new session, and the first part of the prompt
- Lines that start with `+` show the access that the asking session does not have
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
- Each session can send 5 requests at once, then 1 request each 3 seconds
- Each session can have at most 4 helpers at a time, and helpers can go at most 3 levels deep
- Each session can have at most 1 open approval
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
    R->>R: find the session from the VM link, decode and check the request
    alt same or less access
        R->>R: start the helper
    else more access
        R->>I: approval prompt
        I->>R: approve or deny
    end
    R->>G: AgentReply { id, bytes }
    G->>A: the answer
```

- Each VM has its own link to the runner; the runner knows the asking session from the link, never from data in the request
- The guest agent does not decode the request; only the runner does, because roboport treats all data from a VM as hostile
- The runner refuses a request with a bad format, extra bytes or values that exceed the limits
