#!/bin/sh
# Self-check of scripts/rollback_previous_release.sh (review r3 of #1838): on
# any failure it removes only what it made. A caller's directory and what is
# in it survive when its first command fails and when the worktree cannot be
# added; no worktree is left registered. Needs no build: cargo is a stub.
set -eu
here="$(cd "$(dirname "$0")/.." && pwd -P)"
script="$here/scripts/rollback_previous_release.sh"
box="$(mktemp -d)"
trap 'rm -rf -- "$box"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
before="$(git -C "$here" worktree list --porcelain | grep -c '^worktree ')"

check() {
  name="$1" rev="$2" stub="$3" want="$4"
  parent="$box/$name"
  mkdir -p "$parent/sibling"
  echo keep > "$parent/sibling/sentinel"
  echo keep > "$parent/sentinel"
  printf '#!/bin/sh\n%s\n' "$stub" > "$box/cargo-$name"
  chmod +x "$box/cargo-$name"
  set +e
  ROLLBACK_CARGO="$box/cargo-$name" "$script" "$rev" "$parent" >"$box/$name.log" 2>&1
  code=$?
  set -e
  [ "$code" = "$want" ] || fail "$name: exit $code, not $want ($(tail -3 "$box/$name.log"))"
  [ -f "$parent/sentinel" ] || fail "$name: the caller's file is gone"
  [ -f "$parent/sibling/sentinel" ] || fail "$name: the caller's directory is gone"
  left="$(find "$parent" -maxdepth 1 -name 'rollback-release.*' | wc -l)"
  [ "$left" = 0 ] || fail "$name: its own directory was left"
  now="$(git -C "$here" worktree list --porcelain | grep -c '^worktree ')"
  [ "$now" = "$before" ] || fail "$name: a worktree was left registered"
  echo "ok $name"
}

# The first command (this tree's cargo) fails.
check first-command HEAD 'exit 23' 23
# The worktree cannot be added (no such revision); the first command passed.
check no-worktree 0000000000000000000000000000000000000000 'exit 0' 128
# The release's own cargo fails, after the worktree was added.
check release-fails HEAD 'case "$PWD" in */release) exit 24;; esac; exit 0' 24
echo "rollback_previous_release.sh removes only what it made"
