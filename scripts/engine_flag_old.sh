#!/bin/sh
# Runs the old engine with the engine flag configured (core-spec §2.1 M4:
# every engine-dependent journey runs with the flag set to the old engine).
# Used in place of the telecodex binary by the old journeys, which clear the
# environment, so the binary is baked in first:
#   sed "s|@TELECODEX@|$PWD/target/release/telecodex|" scripts/engine_flag_old.sh > flagged-telecodex
#   chmod +x flagged-telecodex; python3 -B tests/stopping_io.py "$PWD/flagged-telecodex"
# When the first argument is a TOML configuration without an [engine_flag]
# section, one is appended naming a flag store beside it. No conversation
# has an owner record, so the flag names the old engine for all of them.
set -eu
real="${ENGINE_FLAG_BINARY:-@TELECODEX@}"
if [ "$#" -ge 1 ] && [ -f "$1" ] && case "$1" in *.toml) true;; *) false;; esac; then
  if ! grep -q '^\[engine_flag\]' "$1"; then
    store="$(cd "$(dirname "$1")" && pwd -P)/engine-flag.sqlite"
    printf '\n[engine_flag]\nstore = "%s"\ntopics = ["*"]\n' "$store" >> "$1"
  fi
fi
exec "$real" "$@"
