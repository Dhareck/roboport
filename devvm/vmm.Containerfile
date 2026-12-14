# VM runner image: Cloud Hypervisor and the guest kernel, nothing on the host
FROM docker.io/library/alpine:3
RUN apk add --no-cache e2fsprogs
ADD --chmod=755 --checksum=sha256:ce7133bf535ed5a4e2a63ea1f26025445a5b1241f73ddfb81ff2fbcb2e803a59 \
    https://github.com/cloud-hypervisor/cloud-hypervisor/releases/download/v55.0/cloud-hypervisor-static \
    /usr/local/bin/cloud-hypervisor
ADD --checksum=sha256:2a8b84bd605c38a189f578106c522390cc2a47c6110c9f110384ffbd261cfd86 \
    https://github.com/cloud-hypervisor/linux/releases/download/ch-release-v7.2.8-20261209/bzImage-x86_64 \
    /opt/roboport/bzImage
