#!/usr/bin/env bash
# Regenerate the demo GIF in docs/img from the tapes in demos/.
#
# Needs: vhs (go install github.com/charmbracelet/vhs@latest), chromium,
# ttyd, ttyrec, ffmpeg, git and cargo (to build roboport).
#
# The demo runs in a fixed folder, /tmp/roboport-demo, which the tape also
# names; it holds an isolated config, state and runtime dir, and a small git
# project. The runner of the demo is stopped after the recording.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEMO_DIR="/tmp/roboport-demo"
BIN="$ROOT/target/release/roboport"
export PATH="$HOME/go/bin:$PATH"

for c in vhs chromium ttyd ttyrec ffmpeg cargo git; do
	command -v "$c" >/dev/null 2>&1 || { echo "missing tool: $c" >&2; exit 1; }
done

echo "==> building roboport"
cargo build --release --manifest-path "$ROOT/Cargo.toml"

echo "==> preparing $DEMO_DIR"
rm -rf "$DEMO_DIR"
mkdir -p "$DEMO_DIR/webapp/src" "$DEMO_DIR/config/roboport" \
	"$DEMO_DIR/state" "$DEMO_DIR/data" "$DEMO_DIR/run" "$DEMO_DIR/bin"
ln -s "$BIN" "$DEMO_DIR/bin/roboport"
# The shell of the demo panes: --norc skips the system bashrc, so the prompt
# is clean and shows no machine name; the env sets that prompt
printf '#!/bin/sh\nexec env PS1="\\w \\$ " /bin/bash --norc -i\n' > "$DEMO_DIR/bin/bash-demo"
chmod +x "$DEMO_DIR/bin/bash-demo"
sed -e "s|@DEMO_AGENT@|$ROOT/demos/demo-agent|" -e "s|@DEMO_DIR@|$DEMO_DIR|" "$ROOT/demos/config.toml" \
	> "$DEMO_DIR/config/roboport/config.toml"
chmod +x "$ROOT/demos/demo-agent"

# The demo project: a small git repo with two commits
cd "$DEMO_DIR/webapp"
git init -q
git config user.email "demo@roboport.dev"
git config user.name "roboport demo"
cat > Cargo.toml <<'EOF'
[package]
name = "webapp"
version = "0.1.0"
edition = "2021"

[dependencies]
axum = "0.7"
tokio = { version = "1", features = ["full"] }
EOF
cat > src/main.rs <<'EOF'
use axum::{Router, routing::get};

#[tokio::main]
async fn main() {
    // TODO: add routes
    let app = Router::new();
    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
EOF
cat > README.md <<'EOF'
# webapp

A small axum app.
EOF
git add -A
git commit -qm "initial commit"
printf '\n// health check for the load balancer\n' >> src/main.rs
git add -A
git commit -qm "add a note for the load balancer"
cd "$ROOT"

# Stop a runner of an earlier run, in the demo env and in the default env
demo_env() {
	ROBOPORT_RUNTIME_DIR="$DEMO_DIR/run" \
		XDG_CONFIG_HOME="$DEMO_DIR/config" \
		XDG_STATE_HOME="$DEMO_DIR/state" \
		XDG_DATA_HOME="$DEMO_DIR/data" "$@"
}
demo_env "$BIN" runner stop >/dev/null 2>&1 || true
"$BIN" runner stop >/dev/null 2>&1 || true

echo "==> recording demos/ide.tape"
# Chrome needs --no-sandbox when the script runs as root, as in a container
if [ "$(id -u)" = 0 ]; then
	export VHS_NO_SANDBOX=1
fi
vhs -o "$ROOT/docs/img/ide.gif" "$ROOT/demos/ide.tape"

echo "==> stopping the demo runner"
demo_env "$BIN" runner stop >/dev/null 2>&1 || true

echo "==> done: docs/img/ide.gif"