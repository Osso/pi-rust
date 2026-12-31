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

# The Ubuntu package server is sometimes slow (15 MB of lists took two minutes), so
# take only bubblewrap from it, and new lists only when the image's lists are too old.
sudo apt-get install -y bubblewrap || { sudo apt-get update && sudo apt-get install -y bubblewrap; }
install_release_program() {
	curl -LsSf --retry 3 "$2" | sudo tar zxf - -C /usr/local/bin --strip-components=1 --no-same-owner --wildcards "*/$1"
}
install_release_program rg https://github.com/BurntSushi/ripgrep/releases/download/14.1.0/ripgrep-14.1.0-x86_64-unknown-linux-musl.tar.gz
install_release_program fd https://github.com/sharkdp/fd/releases/download/v9.0.0/fd-v9.0.0-x86_64-unknown-linux-musl.tar.gz
# The test sandbox (scripts/test-sandbox.py) needs unprivileged user namespaces.
sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0
curl -LsSf https://get.nexte.st/0.9.151/linux | tar zxf - -C "$HOME/.cargo/bin"
curl -LsSf https://astral.sh/uv/0.9.18/install.sh | sh
"$HOME/.local/bin/uv" tool install "git+https://github.com/Osso/pyrun@9ff2d69c98df7d8fa4da8f7ddfd90092ceb52665"
# The test sandbox hides the home directory; it finds the runner through PATH.
echo "$HOME/.local/bin" >> "$GITHUB_PATH"
# Many tests wait for real timeouts and use no processor: run more tests than the four processors.
echo "NEXTEST_TEST_THREADS=6" >> "$GITHUB_ENV"
# The project worker tests mount over the paths of a managed project host.
sudo mkdir -p /opt/pi-project/models
echo '{}' | sudo tee /opt/pi-project/models/preferences.json >/dev/null
sudo touch /opt/pi-project/pi-rust
