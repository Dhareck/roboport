#!/usr/bin/env bash
# Manual end to end check of the GitHub token swap with a real token (issue #22).
# Needs podman, /dev/kvm, the images from build-images.sh (see devvm/README.md),
# and the secret "github": a token with write access to the test repo.
#
# Checks:
#   1  git push of the session branch to the session repo works
#   2  git push to another repo fails
#   3  the VM has the fake token and no real token (env and git config)
#
# The check starts its own runner with a temporary runtime dir, so it does not touch
# the sessions or the VMs of your runner. It reads your normal roboport config.
# It never prints a token or the environment of the VM.
#
# Usage: devvm/check-github-push.sh REPO [--other OWNER/REPO] [--only 1,2,3]
#   REPO     a git repo with a GitHub origin that your token can write to (a scratch repo is best)
#   --other  the repo for check 2; it must be a repo that your token cannot write to
#            (default: octocat/Hello-World)
#   --only   run only these checks
# Variable: ROBOPORT=path/to/roboport (default: roboport in PATH)
# Check 1 makes a branch "roboport/..." in the origin of REPO and deletes it again with
# `git push origin --delete`, which uses your normal git access (for example your SSH key).
# Exit code: 0 if no check failed, 1 if a check failed, 2 if the setup is wrong

set -u

RP=${ROBOPORT:-roboport}
REPO=""
OTHER="octocat/Hello-World"
ONLY="1,2,3"
while (($#)); do
    case $1 in
        --other) OTHER=${2:-}; shift 2 ;;
        --only) ONLY=${2:-}; shift 2 ;;
        -h | --help) sed -n '2,/^set -u/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0 ;;
        -*) echo "unknown option: $1" >&2; exit 2 ;;
        *) REPO=$1; shift ;;
    esac
done
wants() { [[ ",$ONLY," == *",$1,"* ]]; }

[[ -n $REPO && -d $REPO ]] || { echo "give the path of a git repo" >&2; exit 2; }
REPO=$(cd "$REPO" && pwd)
ORIGIN=$(git -C "$REPO" remote get-url origin 2>/dev/null) || { echo "$REPO has no origin remote" >&2; exit 2; }
case $ORIGIN in
    *github.com*) ;;
    *) echo "origin of $REPO is not on github.com" >&2; exit 2 ;;
esac
if wants 1 || wants 3; then
    "$RP" secret ls 2>/dev/null | awk '{ print $1 }' | grep -qx github || {
        echo 'no secret "github": run "roboport secret set github" first' >&2
        exit 2
    }
fi

# An empty origin would make the pushed session branch its default branch, and GitHub
# does not delete a default branch
if wants 1; then
    heads=$(git -C "$REPO" ls-remote --heads origin 2>&1) || {
        echo "cannot read the origin of $REPO: $(head -1 <<<"$heads")" >&2
        exit 2
    }
    grep -qv 'refs/heads/roboport/' <<<"$heads" || {
        echo "the origin of $REPO has no branch except roboport/...: push a main branch first" >&2
        exit 2
    }
fi

# Not in /tmp: /tmp is often a RAM disk
CACHE=${XDG_CACHE_HOME:-$HOME/.cache}
mkdir -p "$CACHE"
WORK=$(mktemp -d "$CACHE/roboport-check.XXXXXX")
export ROBOPORT_RUNTIME_DIR=$WORK/run
export XDG_STATE_HOME=$WORK/state
mkdir -m 700 "$ROBOPORT_RUNTIME_DIR" "$XDG_STATE_HOME"

SESSION=gh-check
PUSHED=""   # branch that check 1 made in the origin and did not delete yet

delete_branch() {
    local out
    out=$(git -C "$REPO" push origin --delete "$1" 2>&1) || {
        echo "delete failed: $(tr '\n' ' ' <<<"$out" | cut -c1-200)"
        return 1
    }
}

cleanup() {
    if [[ -n $PUSHED ]] && ! delete_branch "$PUSHED"; then
        echo "Could not delete the branch. Run: git -C $REPO push origin --delete $PUSHED"
    fi
    "$RP" kill "$SESSION" --with-helpers >/dev/null 2>&1
    "$RP" runner stop >/dev/null 2>&1
    rm -rf "$WORK"
}
trap cleanup EXIT

FAILED=0
# result N PASS|FAIL "text"
result() {
    [[ $2 == FAIL ]] && FAILED=1
    printf '%s check %s: %s\n' "$2" "$1" "$3"
}

wait_ready() {
    local end=$((SECONDS + 120))
    while ((SECONDS < end)); do
        if "$RP" capture "$SESSION" 2>/dev/null | grep -q '^devvm:.*\$ *$'; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# vm_run COMMAND [SECONDS]: type a command in the session shell, wait for its end,
# print its output; the exit code goes to the file $WORK/code, because a $(...) subshell
# would lose a variable. The marker is a time stamp
vm_run() {
    local m end=$((SECONDS + ${2:-120})) screen
    m=$(date +%s%N)
    "$RP" send "$SESSION" "echo START$m; $1; echo END$m:\$?"$'\n'
    while ((SECONDS < end)); do
        screen=$("$RP" capture "$SESSION")
        if grep -qE "^END$m:[0-9]+\$" <<<"$screen"; then
            grep -oE "^END$m:[0-9]+\$" <<<"$screen" | tail -1 | cut -d: -f2 >"$WORK/code"
            awk -v m="$m" '$0 == "START" m { on = 1; next } $0 ~ "^END" m ":[0-9]+$" { exit } on' <<<"$screen"
            return 0
        fi
        sleep 1
    done
    echo 124 >"$WORK/code"
    echo "TIMEOUT"
}

# The pane has 80 columns and wraps long lines, so the lines are joined before a search
flat() { tr -d '\n' <<<"$1"; }
first_line() { tr '\n' ' ' <<<"$1" | cut -c1-160; }

echo "roboport: $("$RP" --version)"
echo "repo: $REPO"
echo "origin: $ORIGIN"
"$RP" new --vm -s -d -n "$SESSION" -C "$REPO" >/dev/null || { echo "cannot start the session" >&2; exit 2; }
wait_ready || { echo "the VM shell shows no prompt in 120 s" >&2; exit 2; }

if wants 1; then
    out=$(vm_run 'git branch --show-current')
    branch=$(grep -oE 'roboport/[A-Za-z0-9._/-]+' <<<"$(flat "$out")" | head -1)
    if [[ -z $branch ]]; then
        result 1 FAIL "cannot read the session branch: $(first_line "$out")"
    else
        out=$(vm_run "git -c user.name=roboport-check -c user.email=check@example.invalid commit --allow-empty -q -m roboport-check && GIT_TERMINAL_PROMPT=0 git push origin HEAD" 180)
        code=$(<"$WORK/code")
        if [[ $code != 0 ]]; then
            result 1 FAIL "push to the session repo failed with exit code $code: $(first_line "$out")"
        elif [[ -z $(git -C "$REPO" ls-remote --heads origin "$branch" 2>/dev/null) ]]; then
            result 1 FAIL "the push worked, but the branch $branch is not in the origin"
        else
            PUSHED=$branch
            if delete_branch "$branch"; then
                PUSHED=""
                result 1 PASS "push of $branch to the session repo works; the check deleted the branch again"
            else
                result 1 PASS "push of $branch to the session repo works; delete it with: git -C $REPO push origin --delete $branch"
            fi
        fi
    fi
fi

if wants 2; then
    target="https://github.com/$OTHER.git"
    out=$(vm_run "GIT_TERMINAL_PROMPT=0 git push $target HEAD:refs/heads/roboport-should-fail" 180)
    code=$(<"$WORK/code")
    if [[ $code == 0 ]]; then
        result 2 FAIL "the push to $OTHER worked; delete it with: git push $target --delete roboport-should-fail"
    elif [[ $code == 124 ]]; then
        result 2 FAIL "the push to $OTHER did not end in 180 s"
    else
        result 2 PASS "the push to $OTHER fails (exit code $code): $(first_line "$out")"
    fi
fi

if wants 3; then
    # The shell tests the values and prints only 2 counts, never a value
    cmd='v=$(env; git config -l; cat ~/.git-credentials 2>/dev/null)'
    cmd+='; r=$(printf "%s" "$v" | grep -cE "(ghp_|gho_|ghu_|ghs_|ghr_|github_pat_)[A-Za-z0-9_]{20,}")'
    cmd+='; f=$(printf "%s" "$v" | grep -c roboport_fake_)'
    cmd+='; echo "COUNTS real=$r fake=$f"'
    out=$(vm_run "$cmd")
    flat_out=$(flat "$out")
    if grep -qE 'COUNTS real=0 fake=[1-9]' <<<"$flat_out"; then
        result 3 PASS "the VM has the fake token and no real token in env or git config"
    elif grep -qE 'COUNTS real=[1-9]' <<<"$flat_out"; then
        result 3 FAIL "the VM has a value that looks like a real GitHub token"
    else
        result 3 FAIL "the VM has no fake token (roboport_fake_...): $(first_line "$out")"
    fi
fi

exit "$FAILED"
