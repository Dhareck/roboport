# DevVM build files
This folder has the podman build files for DevVM sessions.
- `vmm.Containerfile`: Cloud Hypervisor and the guest kernel, pinned by SHA-256
- `guest.Containerfile`: the static guest agent and `roboport-agent`, built from this repository
- `build-images.sh`: builds both images

The user guide is in [docs/devvm.md](../docs/devvm.md).
