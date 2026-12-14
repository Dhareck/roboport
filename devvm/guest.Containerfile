# Guest agent image: static binary built from this repo, no host toolchain needed
# Build from the repo root: podman build -f devvm/guest.Containerfile -t localhost/roboport-guest:dev .
FROM docker.io/library/rust:1-alpine AS build
RUN apk add --no-cache musl-dev
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=+crt-static"
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p roboport-guest --target x86_64-unknown-linux-musl \
    && cp target/x86_64-unknown-linux-musl/release/roboport-guest /roboport-guest

FROM scratch
COPY --from=build /roboport-guest /roboport-guest
