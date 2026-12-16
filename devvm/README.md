# DevVM build files
This folder has the podman build files for DevVM sessions.
- `vmm.Containerfile`: Cloud Hypervisor and the guest kernel, pinned by SHA-256
- `guest.Containerfile`: the static guest agent and `roboport-agent`, built from this repository
- `build-images.sh`: builds both images

The user guide is in [docs/devvm.md](../docs/devvm.md).

## Agent API limits
`check-agent-limits.sh` checks the limits of the agent API in real DevVMs.
The check needs podman, `/dev/kvm` and the images from `build-images.sh`.
The check starts its own runner with a temporary runtime dir, so the check does not touch your sessions or your VMs.
The check reads your normal roboport config, and the check never prints the environment of a VM.

```bash
cargo build
ROBOPORT=target/debug/roboport devvm/check-agent-limits.sh
```

The check takes about 7 minutes, because check D waits for the 5 minute approval timeout.
Up to 11 VMs run at the same time; each VM has the guest memory of your `memory_mb` setting and a disk copy of about 400 MiB.
The script keeps its files in `~/.cache/roboport-check.*`, not in `/tmp`, because `/tmp` can be a RAM disk.
The script stops all its sessions and its runner, and removes its files, after the end.

### Result of 2026-12-16
Versions: `roboport 0.1.0` at commit `7c0b4bc`, protocol 9, guest image `localhost/roboport-guest:dev` (id `bb6b1a573a3a`).
All 17 checks passed.

| Check | Result |
|---|---|
| A: a request of 20 KiB | refused by the guest agent: `request larger than 16384 bytes` |
| A: a prompt of 9 KiB | refused by the runner: `prompt longer than 8192 bytes` |
| A: a prompt of 1 KiB | passes both size limits; the runner answers `a prompt needs a harness` |
| B: helpers 1 to 4 | each starts: `started session` |
| B: helper 5 | denied: `this session has started the maximum number of sessions` |
| B: stop one helper, start another | `stopped`, then `started session`; the limit counts live sessions |
| C: helpers of depth 1, 2 and 3 | each starts |
| C: a helper of depth 3 starts a helper | denied: `helpers of this session cannot start more sessions (depth limit)` |
| D: a request for more access | after 1.5 s the program prints `this request needs more access than this session has` and `waiting for the user to approve or deny it in the roboport IDE (max 5 minutes)` |
| D: no answer | after 5 minutes: `denied: no answer from the user in 5 minutes` |

What the check does not cover: the answer to an approval in the IDE (approve or deny with a key).
The roboport CLI has no command to answer an approval, so a script cannot do this step.

## GitHub push with a real token
The script `check-github-push.sh` checks the GitHub token swap with a real token (issue #22).
Only the owner can run the check, because the check needs the real GitHub token.

The VM never gets your SSH key.
In the VM, `origin` is the HTTPS URL, and `git push` uses a fake token.
The proxy of the runner replaces the fake token with the real token, and only for the session repo.

Before you run the check:
- Store a token with write access to a scratch repo: `roboport secret set github`
  - A fine-grained token with "Contents: read and write" on the scratch repo is the safest choice
  - The token of `gh auth token` also works, but it has access to all your repos
- Use a scratch repo that has a GitHub `origin` and a branch such as `main`
  - If the origin is empty, the pushed session branch becomes the default branch, and GitHub does not delete a default branch
  - The script stops with a message in that situation

```bash
devvm/check-github-push.sh PATH_TO_SCRATCH_REPO
devvm/check-github-push.sh PATH_TO_SCRATCH_REPO --other OWNER/REPO --only 1,2
```

| Check | What the script does | Expected |
|---|---|---|
| 1 | In the VM, commits on the session branch and runs `git push origin HEAD` | the push works, and the branch is in the origin |
| 2 | In the VM, pushes to another repo (default `octocat/Hello-World`, or `--other`) | the push fails |
| 3 | Tests `env` and `git config -l` in the VM | a `roboport_fake_` value is there, and no value looks like a real token |

- The script starts its own runner, so the script does not touch your sessions
- The script prints no token and no environment; check 3 prints only 2 counts
- Check 1 makes a branch `roboport/...` in the origin and deletes the branch with `git push origin --delete`
  - This step uses your normal git access, for example your SSH key
  - If the step fails, the script prints the command to run
- The `--other` repo must be a repo that your token cannot write to
- Check 3 finds tokens by their prefix: `ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_` and `github_pat_`
  - The script cannot compare with the real token, because no command prints a secret

### Result of 2026-12-16
The owner ran the script with a real token (roboport 0.1.0, protocol 10, commit `d36395c`).

| Check | Result |
|---|---|
| 1: push of the session branch to the session repo | PASS |
| 2: push to `octocat/Hello-World` | PASS: `remote: No anonymous write access`, so the proxy sent no token to the other repo |
| 3: fake token in the VM | PASS: a fake token, no value that looks like a real token |

- The branch delete after check 1 failed, because the scratch repo was empty and the pushed branch became its default branch
  - The script now checks for an empty origin before the push
- The scratch repo had a default branch problem only; the token swap had no bug
