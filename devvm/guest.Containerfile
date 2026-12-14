# Guest agent image: static guest agent and roboport-agent built from this repo, no host toolchain needed
# Build from the repo root: podman build -f devvm/guest.Containerfile -t localhost/roboport-guest:dev .
FROM docker.io/library/rust:1-alpine AS build
RUN apk add --no-cache musl-dev
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p roboport-guest -p roboport-agent-cli --target x86_64-unknown-linux-musl \
    && cp target/x86_64-unknown-linux-musl/release/roboport-guest /roboport-guest \
    && cp target/x86_64-unknown-linux-musl/release/roboport-agent /roboport-agent

FROM scratch
COPY --from=build /roboport-guest /roboport-guest
COPY --from=build /roboport-agent /roboport-agent
