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
curl -LsSf https://astral.sh/uv/0.9.18/install.sh | sh
"$HOME/.local/bin/uv" tool install "git+https://github.com/Osso/pyrun@9ff2d69c98df7d8fa4da8f7ddfd90092ceb52665"
# The test sandbox hides the home directory; it finds the runner through PATH.
echo "$HOME/.local/bin" >> "$GITHUB_PATH"
# TEMPORARY probe: nested PID namespace as in the crash recovery tests.
bwrap --version
for options in "--bind / / --unshare-pid --die-with-parent --proc /proc" "--bind / / --unshare-user --unshare-pid --proc /proc" "--bind / / --unshare-pid"; do
	echo "probe: $options"
	scripts/cargo-runner.sh /usr/bin/bwrap $options /usr/bin/id || echo "probe exit $?"
done
grep -E ' /proc' /proc/self/mountinfo || true
