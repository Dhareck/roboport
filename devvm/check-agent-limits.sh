#!/usr/bin/env bash
# Manual end to end check of the agent API limits in real DevVMs.
# Needs podman, /dev/kvm and the images from build-images.sh (see devvm/README.md).
#
# The check starts its own runner with a temporary runtime dir, so it does not touch
# the sessions or the VMs of your runner. It reads your normal roboport config.
# It never prints the environment of a VM.
#
# Usage: devvm/check-agent-limits.sh
# Variable: ROBOPORT=path/to/roboport (default: roboport in PATH)
# Time: about 7 minutes (check D waits for the 5 minute approval timeout)
# Exit code: 0 if no check failed (a skipped check is not a failure), 1 otherwise

set -u

RP=${ROBOPORT:-roboport}
# Not in /tmp: /tmp is often a RAM disk, and each VM has a disk copy of about 400 MiB
CACHE=${XDG_CACHE_HOME:-$HOME/.cache}
mkdir -p "$CACHE"
WORK=$(mktemp -d "$CACHE/roboport-check.XXXXXX")
export ROBOPORT_RUNTIME_DIR=$WORK/run
export XDG_STATE_HOME=$WORK/state
mkdir -m 700 "$ROBOPORT_RUNTIME_DIR" "$XDG_STATE_HOME"

cleanup() {
    for s in lim-a lim-b lim-c lim-d; do
        "$RP" kill "$s" --with-helpers >/dev/null 2>&1
    done
    "$RP" runner stop >/dev/null 2>&1
    rm -rf "$WORK"
}
trap cleanup EXIT

# result FILE-TAG PASS|FAIL|SKIP "name" "detail"
result() {
    printf '%s\t%s\t%s\n' "$2" "$3" "$4" >>"$WORK/result.$1"
    printf '  %s: %s (%s)\n' "$2" "$3" "$4"
}

# Wait until the shell of a session shows its prompt
wait_ready() {
    local s=$1 end=$((SECONDS + 120))
    while ((SECONDS < end)); do
        if "$RP" capture "$s" 2>/dev/null | grep -q '^devvm:.*\$ *$'; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# vm_start SESSION COMMAND: type a command in the shell of a session; sets MARK
vm_start() {
    # A time stamp, because a counter would not survive in a $(...) subshell
    MARK=$(date +%s%N)
    "$RP" send "$1" "echo START$MARK; $2; echo END$MARK:\$?"$'\n'
}

# vm_screen SESSION: the lines between START and END of the last vm_start (END may be missing)
vm_screen() {
    "$RP" capture "$1" | awk -v m="$MARK" '
        $0 == "START" m { on = 1; next }
        $0 ~ "^END" m ":[0-9]+$" { exit }
        on'
}

# vm_wait SESSION SECONDS: wait for END, then print the output
vm_wait() {
    local end=$((SECONDS + $2))
    while ((SECONDS < end)); do
        if "$RP" capture "$1" | grep -qE "^END$MARK:[0-9]+\$"; then
            vm_screen "$1"
            return 0
        fi
        sleep 1
    done
    vm_screen "$1"
    echo "TIMEOUT"
    return 1
}

# vm_run SESSION COMMAND [SECONDS]
vm_run() {
    vm_start "$1" "$2" && vm_wait "$1" "${3:-90}"
}

# expect TAG NAME OUTPUT TEXT: the output must contain the text
# The pane has 80 columns and wraps long lines, so the lines are joined before the search
expect() {
    if grep -qF -- "$4" < <(tr -d '\n' <<<"$3"); then
        result "$1" PASS "$2" "$4"
    else
        result "$1" FAIL "$2" "expected: $4; got: $(tr '\n' ' ' <<<"$3" | cut -c1-200)"
    fi
}

new_session() {
    "$RP" new --vm -s -d -n "$1" >/dev/null || return 1
    wait_ready "$1"
}

check_a() {
    echo "Check A: request size"
    new_session lim-a || { result a FAIL "start session" "no prompt in 120 s"; return; }
    local out
    out=$(vm_run lim-a 'roboport-agent new --name big "$(head -c 20000 /dev/zero | tr -c x x)"')
    expect a "20 KiB request is refused by the guest agent" "$out" "request larger than 16384 bytes"
    out=$(vm_run lim-a 'roboport-agent new --name mid "$(head -c 9000 /dev/zero | tr -c x x)"')
    expect a "9 KiB prompt is refused by the runner" "$out" "prompt longer than 8192 bytes"
    out=$(vm_run lim-a 'roboport-agent new --name small "$(head -c 1000 /dev/zero | tr -c x x)"')
    expect a "1 KiB prompt passes both size limits" "$out" "a prompt needs a harness"
}

check_b() {
    echo "Check B: 4 helpers at a time"
    new_session lim-b || { result b FAIL "start session" "no prompt in 120 s"; return; }
    local out i
    for i in 1 2 3 4; do
        out=$(vm_run lim-b "roboport-agent new --name b$i" 120)
        expect b "helper $i starts" "$out" "started session"
    done
    out=$(vm_run lim-b "roboport-agent new --name b5" 120)
    expect b "5th helper is denied" "$out" "maximum number of sessions"
    # The request limit of the runner allows 5 requests at once, then 1 per 3 seconds
    sleep 10
    out=$(vm_run lim-b 'roboport-agent kill $(roboport-agent ls | awk '"'"'$3 == "b1" { print $1 }'"'"')')
    expect b "a helper can be stopped" "$out" "stopped"
    out=$(vm_run lim-b "roboport-agent new --name b6" 120)
    expect b "a new helper starts after a stop" "$out" "started session"
}

check_c() {
    echo "Check C: depth 3"
    new_session lim-c || { result c FAIL "start session" "no prompt in 120 s"; return; }
    local out parent=lim-c n
    for n in c1 c2 c3; do
        out=$(vm_run "$parent" "roboport-agent new --name $n" 120)
        expect c "helper $n starts" "$out" "started session"
        wait_ready "$n" || { result c FAIL "helper $n shell" "no prompt in 120 s"; return; }
        parent=$n
    done
    out=$(vm_run c3 "roboport-agent new --name c4" 120)
    expect c "helper of depth 3 cannot start a helper" "$out" "depth limit"
}

# Runs in the background: it waits for the approval timeout
check_d() {
    echo "Check D: approval wait text"
    new_session lim-d || { result d FAIL "start session" "no prompt in 120 s"; return; }
    local out
    if vm_run lim-d 'roboport-agent whoami' 30 | grep -q '^presets:.*full'; then
        result d SKIP "approval wait text" "the session already has full network"
        return
    fi
    vm_start lim-d 'roboport-agent new --name wide --allow limit-check.invalid'
    sleep 4
    out=$(vm_screen lim-d)
    expect d "wait text, first line" "$out" "this request needs more access than this session has"
    expect d "wait text, second line" "$out" "waiting for the user to approve or deny it in the roboport IDE (max 5 minutes)"
    out=$(vm_wait lim-d 330)
    expect d "no answer ends in a denial" "$out" "denied: no answer from the user in 5 minutes"
}

echo "roboport: $("$RP" --version)"
echo "work dir: $WORK"
check_d >"$WORK/out.d" 2>&1 &
D_PID=$!
check_a
check_b
check_c
echo "Waiting for check D (5 minute approval timeout)"
wait "$D_PID"
cat "$WORK/out.d"

echo
echo "Summary"
cat "$WORK"/result.* 2>/dev/null | awk -F'\t' '{ printf "%-5s %s\n", $1, $2; n[$1]++ } END { print ""; for (k in n) printf "%s: %d\n", k, n[k] }'
if cat "$WORK"/result.* 2>/dev/null | grep -q '^FAIL'; then
    exit 1
fi
exit 0
