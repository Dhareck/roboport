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
