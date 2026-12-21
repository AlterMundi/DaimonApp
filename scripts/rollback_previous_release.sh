#!/bin/sh
# Runs a previous release's own core on the stores this tree's renewal
# leaves behind (#1822, review r2 of #1838): a running handover after a
# crash, and goal waits after a finished handover. See
# crates/daimon-core/tests/rollback/previous_release.rs.
#   scripts/rollback_previous_release.sh REV [WORKDIR]
# REV: the release to roll back to (c9ec6138, 613a0115, ...). WORKDIR (a
# temporary directory by default) holds its worktree, its own build target
# (never this tree's: two workspaces in one target mix their daimon-core)
# and the stores; it is removed at the end.
set -eu
rev="$1"
here="$(cd "$(dirname "$0")/.." && pwd -P)"
work="${2:-$(mktemp -d)}"
mkdir -p "$work/stores"
trap 'git -C "$here" worktree remove --force "$work/release" 2>/dev/null || true; rm -rf "$work"' EXIT
# This tree writes the stores.
(cd "$here" && ROLLBACK_SNAPSHOTS="$work/stores" cargo test --locked -p daimon-core --test rollback)
# The release reads them.
git -C "$here" worktree add --detach "$work/release" "$rev"
cp "$here/crates/daimon-core/tests/rollback/previous_release.rs" \
  "$work/release/crates/daimon-core/tests/zz_previous_release.rs"
(cd "$work/release" && CARGO_TARGET_DIR="$work/target" ROLLBACK_SNAPSHOTS="$work/stores" \
  cargo test --locked -p daimon-core --test zz_previous_release -- --nocapture)
