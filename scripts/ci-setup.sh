#!/usr/bin/env bash
# Installs what ./run-tests.sh needs on a GitHub Ubuntu runner (.github/workflows/ci.yml).
set -euo pipefail

if [[ ${1:-} == --help ]]; then
	echo "usage: scripts/ci-setup.sh   Install the test tools on a GitHub Ubuntu runner."
	exit 0
elif [[ $# -gt 0 ]]; then
	echo "unknown argument: $1" >&2
	exit 2
fi
if [[ ${GITHUB_ACTIONS:-} != true ]]; then
	echo "scripts/ci-setup.sh changes system settings; run it only on a GitHub runner" >&2
	exit 1
fi

sudo apt-get update
sudo apt-get install -y bubblewrap ripgrep fd-find
# The test sandbox mounts over the program file, so a link does not work.
sudo cp -L /usr/bin/fdfind /usr/local/bin/fd
# The test sandbox (scripts/test-sandbox.py) needs unprivileged user namespaces.
sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0
curl -LsSf https://get.nexte.st/0.9.151/linux | tar zxf - -C "$HOME/.cargo/bin"
