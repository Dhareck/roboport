# Static guest agent build, no host toolchain needed
FROM docker.io/library/rust:1-alpine
RUN apk add --no-cache musl-dev
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"
