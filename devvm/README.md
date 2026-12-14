# DevVM

A DevVM session runs in its own microVM (Cloud Hypervisor), not on your machine.
Nothing is installed on the host: Cloud Hypervisor, the kernel and the build tools run in podman.

## What you need

- podman (rootless)
- `/dev/kvm`
- systemd-creds (for encrypted secrets; without it, secrets are plain 0600 files)

## Setup (once)

1. Build the helper images (Cloud Hypervisor + kernel, and the guest agent):

   ```bash
   devvm/build-images.sh
   ```

2. Build the VM image (it is also built on first use, about 35 s):

   ```bash
   roboport devvm build
   ```

3. Claude login for the VMs. Run the official command yourself, then store the token:

   ```bash
   claude setup-token
   roboport secret set claude
   ```

4. Optional: a GitHub token, so the agent can push its branch. Use a fine-grained token
   with access to the repos you need only:

   ```bash
   roboport secret set github
   ```

## Use

- `roboport new --vm "prompt"`: Claude in a new DevVM, in a copy of the current repo
- `roboport new --vm -s`: a shell in a new DevVM
- In the IDE: the composer has an Isolation field (naked / devvm)
- `roboport fetch <session>`: copy the session branch `roboport/<name>-<id>` into your repo.
  In the IDE: prefix, then `g`

## What the VM gets

- **Repo:** a clone of your repo (all branches and tags), plus your uncommitted changes to tracked files,
  on a new branch. Untracked files are not copied. `origin` is the HTTPS URL of your origin.
- **Config:** copies of `[devvm] sync` (default: `~/.claude/settings.json`, `CLAUDE.md`, `agents`,
  `skills`, `commands`, `~/.bashrc`, `~/.inputrc`). One way only. Files with "credential" or
  "secret" in the name are never copied.
- **Secrets:** as environment variables only, never on a disk (`[devvm.secret_env]`).
  `CLAUDE_CODE_OAUTH_TOKEN` comes from the secret `claude`.
- **GitHub:** a fake token. The egress proxy swaps it for the real token only for:
  - git fetch and clone
  - git push to the session repo
  - API reads (GET)
  - API writes under `/repos/<session repo>/`
  - GraphQL (limited by the scope of your token)

  Everything else goes without a token.

## Network

The VM has no network device. Its only way out is the egress proxy of the runner:

- allowlist of domains (`[devvm.network]`, presets: `agent`, `github`, `registries`, `full`, `none`)
- ports 443 and 80 only
- no IP addresses, no private or local addresses (also when DNS points there)
- the TLS name and the `Host` header must match the allowed name

The runner log (`~/.local/state/roboport/runner.log`) records each allowed and blocked request.

## Config

```toml
[devvm]
base_image = "docker.io/library/alpine:3"
setup = "..."          # shell script run as root at image build, with network
cpus = 2
memory_mb = 2048
disk_gb = 8
sync = [".claude/settings.json", ".claude/CLAUDE.md"]
github_secret = "github"

[devvm.network]
presets = ["agent", "github"]
allow = ["*.example.com"]
ports = [443, 80]

[devvm.secret_env]
CLAUDE_CODE_OAUTH_TOKEN = "claude"
```

## Limits

- The agent can read its own Claude token. It can send it only to allowed domains. Keep the allowlist small.
- No mount mode (your folder shared live into the VM): the VM could plant `.git` or other files that run code on the host. Use clone mode and `roboport fetch`. A read-only view from the VM to the host is a possible later option.
