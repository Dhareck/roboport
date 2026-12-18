# DevVM threads
A DevVM thread runs the agent in its own microVM, not on your machine.
The agent works on a copy of your repository, and can reach only the internet domains that you allow.
After the agent commits its work, you copy its branch into your repository with one command.

## When to use a DevVM thread
- Use a DevVM thread for an agent that works alone, for example with all permissions on
- Use a naked thread for work that needs your machine, for example your local services or files in other folders

## How a DevVM works
- Each DevVM thread has one VM; all panes and tabs of the thread run in the same VM
- The VM runs Alpine Linux with Claude Code, as the user `agent`
- Cloud Hypervisor runs the VM, in a rootless podman container
- The VM has no network card; its only way out is the egress proxy of the runner
- The VM has no access to your files; the runner copies in only the repo and the config that you choose
- When the thread ends, roboport deletes the VM and its disk

The picture shows what goes into the VM, and what comes back:

```mermaid
flowchart LR
    subgraph host["your machine"]
        repo["your repository"]
        home["your home folder"]
        secrets["secrets"]
        proxy["egress proxy"]
    end
    subgraph vm["DevVM"]
        clone["repo clone on branch roboport/name-id"]
        cfg["config copies"]
        env["environment variables"]
        agent["agent"]
    end
    repo -- "bundle and patch" --> clone
    home -- "sync list only" --> cfg
    secrets -- "at VM start" --> env
    clone -- "roboport thread fetch: commits only" --> repo
    agent -- "all network traffic" --> proxy
    proxy -- "allowed domains only" --> internet["internet"]
```

## One-time setup
You need rootless podman and `/dev/kvm`.
Your machine gets no new packages; all tools run in podman.

1. Build the 2 helper images (the VM program with its kernel, and the guest agent):
   ```bash
   devvm/build-images.sh
   ```
2. Build the VM disk image (about 35 seconds; roboport also builds the image on first use):
   ```bash
   roboport devvm build
   ```
3. Create a Claude token, then store the token for roboport:
   ```bash
   claude setup-token
   roboport secret set claude
   ```
4. Optional: store a GitHub token, so the agent can push its branch:
   ```bash
   roboport secret set github
   ```
   - Use a fine-grained token with access to the repositories that you need only

Read [Secrets and tokens](secrets.md) to learn how roboport keeps the tokens safe.

## Start a DevVM thread
Go into your git repository, then start the thread:

```bash
cd ~/dev/my-project
roboport new --vm "add input checks to the signup form"
```

- In the IDE, open the composer (prefix key, then `c`) and set Isolation to `devvm`
- For a shell in a VM, use `roboport new --vm -s`

The pane shows the start steps, for example:

```text
roboport: booting the VM
roboport: copying the repo into the VM (1250 KiB)
roboport: uncommitted changes applied (untracked files are not copied)
```

Then `claude` or the shell starts in the repository folder in the VM.
The first start after a new image build takes longer; a normal start takes a few seconds.

The life of a DevVM thread:

```mermaid
sequenceDiagram
    participant You
    participant R as runner
    participant VM
    You->>R: roboport new --vm
    R->>VM: start the VM from a copy of the image
    R->>VM: copy the repo, the config and the secrets
    R->>VM: start claude
    Note over VM: the agent works and commits
    You->>R: roboport thread fetch
    R->>VM: get the thread branch
    R-->>You: branch roboport/name-id in your repo
    You->>R: roboport thread kill
    R->>VM: stop the VM
    R->>R: delete the VM disk
```

## What the VM gets
- **Repository**: a clone with all your branches and tags, on a new branch `roboport/<name>-<id>`
  - Your uncommitted changes to tracked files come along
  - Untracked files and ignored files stay on your machine
  - `origin` is the HTTPS URL of your origin, also if your origin uses SSH
  - The VM gets your git name and email, so the agent can commit
- **The agent config**: copies of the files in the `sync` list (see below)
- **Claude login**: the token from `roboport secret set claude`, as the variable `CLAUDE_CODE_OAUTH_TOKEN`
- **GitHub**: a fake token; the proxy swaps the fake token for your real token on allowed requests
- `roboport-agent`: a program that lets the agent start helper threads; see [Agent API](agent-api.md)

## Get the work back
Tell the agent to commit its work.

### Review first
Look at the work before you fetch it:

```bash
roboport thread diff "add input checks"
```

- In the IDE: push the prefix key, then `G`; push `enter` in the popup to fetch
- The sidebar shows `vm:3` when 3 commits are not in your repo yet, and `vm:?` when roboport does not know
- Git runs in the VM. Your machine reads only text, and runs no git command on the content of the VM for the diff
- The text comes from the agent, so the runner removes escape sequences and hidden characters first
- Changes that the agent did not commit are not in the diff, and the fetch does not copy them

```mermaid
flowchart LR
    vm["VM: git diff, cut at 512 KiB"] --> runner["runner: remove escape sequences"]
    runner --> cli["roboport thread diff"]
    runner --> ide["IDE popup"]
```

### Fetch
Copy the branch into your repository:

```bash
roboport thread fetch "add input checks"
```

- In the IDE: push the prefix key, then `g`
- The branch appears in your repository as `roboport/<name>-<id>`
- Your working tree and your current branch do not change
- Run the fetch again to get new commits; the fetch replaces the old branch tip
- After the fetch, roboport asks the VM once more. If no commit is left, no file is uncommitted, and the agent is idle, roboport marks the thread as done (the message says `marked done`)

Then examine the work and merge the branch as usual:

```bash
git log -p main..roboport/add-input-checks-to-the-4
git merge roboport/add-input-checks-to-the-4
```

The fetch is safe: git on your machine reads only commits from the VM, and never runs hooks or settings from the VM.

### Done threads and the VM disk
The VM disk is deleted when the thread stops.
So roboport never stops a done DevVM thread by itself while the VM has commits that are not fetched, or files that are not committed.
The sidebar shows ` !` after the name, and the footer tells the reason.

1. Look at the work (`roboport thread diff`)
2. Ask the agent to commit all files
3. Run `roboport thread fetch`; the thread is marked as done, and after `archive_after` roboport stops it and keeps a record

A record of a DevVM thread shows the name, the branch and the last screen. It cannot start again, because the disk is gone; the branch in your repo has the commits.
A DevVM thread with no repo is never archived, because its files exist only in the VM.
See [Done threads and the archive](ide.md#done-threads-and-the-archive).

## Push from the VM
If you stored a GitHub token, the agent can push the thread branch:

```bash
git push origin HEAD
```

- The agent can push only to the repository of the thread (the `origin` of your repo)
- A push to any other repository goes without a token, so GitHub refuses the push
- `gh` works too, with the same limits

## Config sync
roboport copies some files from your home folder into the VM home folder when the VM starts.
The copy goes one way only: no file from the VM comes back to your home folder.

The default list:
- `~/.claude/settings.json`
- `~/.claude/CLAUDE.md`
- `~/.claude/agents/`
- `~/.claude/skills/`
- `~/.claude/commands/`
- `~/.claude/themes/`, for custom Claude themes
- `~/.pi/agent/settings.json`, `keybindings.json` and `AGENTS.md`
- `~/.pi/agent/skills/`, `extensions/`, `prompts/` and `themes/`
- `~/.bashrc`
- `~/.inputrc`

roboport also copies the files that your Claude status line command names, for example `~/.claude/statusline.sh`.
roboport copies a status line file only from `~/.claude/`, `~/.config/`, `~/.local/bin/` or `~/bin/`.
The default VM image has `jq`, GNU `coreutils` and `ncurses` (`tput`), which status line scripts often use.

Change the list with `sync` in the [configuration](config.md#devvm).
roboport does not show an entry of the list that is not in your home folder.
roboport never copies a file with "credential" or "secret" in its name, `.claude.json`, `auth.json` (the pi logins), `*.pem` or `*.key`.
roboport writes a small `.claude.json` in the VM, so `claude` skips the first-start questions and trusts the repo folder.
Only your theme comes from your own `.claude.json`.

## Settings for each project
A `[project.NAME]` table in your config gives one project its own DevVM settings.
NAME is the folder name of the git repository root.
The settings are the network presets, domains and ports, the secrets, the setup script, `cpus` and `memory_mb`.

```toml
[project.web.network]
presets = ["agent", "github", "registries"]

[project.docs.network]
presets = ["agent"]
```

With this config, a thread in `~/dev/web` can reach the package registries, and a thread in `~/dev/docs` cannot.
Neither thread needs a flag.
The composer shows the settings that apply.
See [the config reference](config.md#projectname) for the matching rule and the order of settings.

A project with its own `setup` gets its own VM image.
roboport builds that image on the first start in the project.
To build it before, run `roboport devvm build --project NAME`, or run `roboport devvm build` in a folder of the project.
roboport keeps each image that a VM used in the last 24 hours, so a project image stays while you use it.
Only your own config sets project settings; a file in the repository never does.

## Network
The VM can reach only the domains on the allowlist.

| Preset | Domains |
|---|---|
| `agent` | `api.anthropic.com`, `claude.ai` |
| `github` | `github.com`, `api.github.com`, `codeload.github.com`, `objects.githubusercontent.com`, `raw.githubusercontent.com` |
| `registries` | npm, PyPI, crates.io, Go proxy, Alpine packages |
| `full` | all public domains |
| `none` | no domains |

The default is `agent` and `github`.
Add your own domains with `allow`, for example `"*.example.com"` for all subdomains of `example.com`.

The limits that follow apply always, also with `full`:
- Ports 443 and 80 only (change with `ports`)
- No IP addresses, only domain names
- No private or local addresses, also if a domain name points to one, for example `10.x`, `192.168.x`, `127.x` or the Tailscale range
- For HTTPS, the TLS name must be the allowed domain
- For HTTP, the `Host` header must be the allowed domain

The proxy checks each connection in the order that follows:

```mermaid
flowchart TD
    req["a program in the VM opens a connection"] --> port{"port 443 or 80?"}
    port -- no --> deny["blocked"]
    port -- yes --> ip{"domain name, not an IP address?"}
    ip -- no --> deny
    ip -- yes --> list{"domain on the allowlist?"}
    list -- no --> deny
    list -- yes --> addr{"domain points to a public address?"}
    addr -- no --> deny
    addr -- yes --> name{"TLS name or Host header is the same domain?"}
    name -- no --> deny
    name -- yes --> allow["allowed"]
```

The runner log `~/.local/state/roboport/runner.log` shows each allowed and blocked request.

The log can show a blocked request to `downloads.claude.ai`.
Claude Code uses that domain for updates, the official plugin marketplace and a model catalog.
Claude works in the VM without that domain, so roboport keeps the domain blocked:
- The domain gives the VM new code, for example plugins
- DevVMs disable the Claude updates, because the VM image installs Claude
- To use plugins from the official marketplace in a DevVM, add `"downloads.claude.ai"` to `allow`

## Change the VM image
The default image is Alpine with bash, git, curl, ripgrep and Claude Code.
To add tools, change `setup` in the [configuration](config.md#devvm), for example:

```toml
[devvm]
setup = """
apk add --no-cache bash curl git ripgrep libgcc libstdc++ ca-certificates openssh-client python3 nodejs npm
su agent -s /bin/sh -c 'curl -fsSL https://claude.ai/install.sh | bash'
"""
```

- The script runs as root, one time, when roboport builds the image
- The script has network access; the agent never runs at that time
- A change to `setup` or `base_image` makes roboport build a new image on the next start
- roboport keeps the newest image in `~/.local/share/roboport/images/`
- roboport removes older images that no VM start used in the last 24 hours
- Threads that run continue to work, because each thread has its own copy of the disk

## pi in a DevVM
The default image has no pi.
A pi thread in a VM without pi stops with a message that names this section.
On your machine, a pi thread without a `pi` program on your `PATH` stops with a message too; a shell function or an alias named `pi` does not count.
pi needs Node.js 22.19 or later.
Add Node.js and pi to `setup`, for example:

```toml
[devvm]
setup = """
apk add --no-cache bash curl git ripgrep libgcc libstdc++ ca-certificates openssh-client tzdata jq coreutils ncurses nodejs npm
su agent -s /bin/sh -c 'curl -fsSL https://claude.ai/install.sh | bash'
npm install -g --ignore-scripts @earendil-works/pi-coding-agent
"""
```

- Make sure that `node --version` in the image gives 22.19 or later; use a newer `base_image` if it does not
- roboport never copies your pi logins (`~/.pi/agent/auth.json`) into the VM
- Give pi an API key as a secret instead:

```bash
roboport secret set anthropic
```

```toml
[devvm.secret_env]
CLAUDE_CODE_OAUTH_TOKEN = "claude"
ANTHROPIC_API_KEY = "anthropic"
```

- The `agent` network preset has only `api.anthropic.com` and `claude.ai`
- For another model provider, add its API domain to `allow`, and give its key variable, for example `OPENAI_API_KEY`

## Limits
- The agent can read its own Claude token, and can send the token to the allowed domains; keep the allowlist small
- Untracked files do not go into the VM; commit or stage the files that the agent needs
- roboport does not share your folder live into the VM ("mount mode"), because the VM could put files there that run code on your machine
- DevVM threads run on the local runner only; remote runners do not exist yet
