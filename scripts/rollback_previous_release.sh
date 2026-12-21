#!/bin/sh
# Runs a previous release's own core on the stores this tree's renewal
# leaves behind (#1822, reviews r2 and r3 of #1838): a running handover after
# a crash, goal waits after a finished handover, a held message. See
# crates/daimon-core/tests/rollback/previous_release.rs.
#   scripts/rollback_previous_release.sh REV [PARENT]
# REV: the release to roll back to (c9ec6138, 613a0115, ...). PARENT (the
# system's temporary directory by default) is where the script makes a new
# directory of its own for the release's worktree, its own build target
# (never this tree's: two workspaces in one target mix their daimon-core)
# and the stores. Only what the script made is removed: that directory,
# and the worktree once this run added it; never PARENT nor anything in it.
# scripts/rollback_previous_release_test.sh checks that.
set -eu
rev="$1"
parent="${2:-${TMPDIR:-/tmp}}"
here="$(cd "$(dirname "$0")/.." && pwd -P)"
cargo="${ROLLBACK_CARGO:-cargo}"
[ -d "$parent" ] || { echo "no directory $parent" >&2; exit 2; }
parent="$(cd "$parent" && pwd -P)"
work=""
added=""
cleanup() {
  if [ -n "$added" ]; then
    git -C "$here" worktree remove --force "$added" 2>/dev/null || true
  fi
  # Only the directory this run made, by its exact name.
  case "$work" in
    "$parent"/rollback-release.*) rm -rf -- "$work" ;;
  esac
}
trap cleanup EXIT
trap 'exit 130' INT TERM
work="$(mktemp -d "$parent/rollback-release.XXXXXXXX")"
mkdir "$work/stores"
# This tree writes the stores.
(cd "$here" && ROLLBACK_SNAPSHOTS="$work/stores" "$cargo" test --locked -p daimon-core --test rollback)
# The release reads them.
git -C "$here" worktree add --detach "$work/release" "$rev"
added="$work/release"
cp "$here/crates/daimon-core/tests/rollback/previous_release.rs" \
  "$work/release/crates/daimon-core/tests/zz_previous_release.rs"
(cd "$work/release" && CARGO_TARGET_DIR="$work/target" ROLLBACK_SNAPSHOTS="$work/stores" \
  "$cargo" test --locked -p daimon-core --test zz_previous_release -- --nocapture)
