#!/bin/sh
# Build the podman images that DevVMs need. Nothing is installed on the host
set -eu
cd "$(dirname "$0")/.."
podman build -t localhost/roboport-vmm:dev -f devvm/vmm.Containerfile devvm
podman build -t localhost/roboport-guest:dev -f devvm/guest.Containerfile .
