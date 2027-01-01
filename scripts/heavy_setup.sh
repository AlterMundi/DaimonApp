#!/usr/bin/env bash
# Prepares a rented Ubuntu machine, as root, for the jobs of heavy-jobs.json. They run as the owner of $HOME.
# heavy_setup.sh TOOLCHAIN_FILE
set -euo pipefail
user=$(stat -c %U "$HOME")
channel=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$1")
apt-get update -q
apt-get install -y -q sudo git curl build-essential pkg-config psmisc tmux openssl python3-yaml python3-venv
# The runners of CI have a recent Node.
node=v24.4.1
if [ "$(node --version 2>/dev/null)" != "$node" ]; then
  curl -sSfL "https://nodejs.org/dist/$node/node-$node-linux-x64.tar.xz" | tar xJ -C /usr/local --strip-components=1 --exclude='*.md' --exclude=LICENSE
fi
timeout 270s bash scripts/ci_media_tools.sh
command -v uv >/dev/null || curl -sSfL https://astral.sh/uv/install.sh | env UV_INSTALL_DIR=/usr/local/bin INSTALLER_NO_MODIFY_PATH=1 sh
runuser -u "$user" -- sh -euc 'curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "$0" -c rustfmt,clippy' "$channel"
