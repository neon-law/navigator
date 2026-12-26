#!/usr/bin/env bash
# Idempotent Cloud Agent bootstrap for the Neon Law Navigator workspace.
#
# PostgreSQL is the storage authority. `.cursor/start.sh` runs the disposable
# test server from the pinned `navigator/postgres` image. This script installs
# Docker so that container can start, plus the Rust toolchain, KIND, Helm, the
# wasm32 target, the pinned Dioxus CLI, and the pinned Chrome for Testing pair
# the browser E2E harness uses. It does not create a KIND cluster; agents start
# a task-owned tier with `hudson dev worktree-env up` when a browser or
# local-dev loop needs one.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

# 0. System packages the workspace test gate needs but that the base image
#    does not ship. Each is required by `cargo nextest run --workspace`, not by
#    `cargo build`:
#      * libssl-dev / pkg-config — the `fantoccini` WebDriver client (a
#        browser-e2e dev-dependency) pulls in `openssl-sys`, which needs the
#        OpenSSL development headers to compile.
#      * lld — the LLVM linker CI links the ~40 test binaries with; several
#        statically link most of the tree, so the default linker is slower and
#        far heavier on RAM (see .github/workflows/ci.yml).
#      * kubectl — `cli::devx::ship` tests render manifests with
#        `kubectl kustomize`; without it those tests fail with ENOENT.
#      * Docker CE + fuse-overlayfs + iptables-legacy — the disposable
#        PostgreSQL fixture is a container. Pin matches
#        https://cursor.com/docs/cloud-agent/setup#running-docker.
#    Idempotent: apt is a no-op when the packages are current, binaries install
#    only when absent, and the whole step is skipped without passwordless sudo
#    (a base image that already ships these).
if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
  apt_env=(DEBIAN_FRONTEND=noninteractive)
  apt_get=(apt-get -o Dpkg::Options::=--force-confold)
  need_apt=()
  pkg-config --exists openssl 2>/dev/null || need_apt+=(libssl-dev pkg-config)
  command -v ld.lld >/dev/null 2>&1 || need_apt+=(lld)
  command -v fuse-overlayfs >/dev/null 2>&1 || need_apt+=(fuse3 fuse-overlayfs)
  command -v iptables >/dev/null 2>&1 || need_apt+=(iptables)
  command -v unzip >/dev/null 2>&1 || need_apt+=(unzip)
  command -v curl >/dev/null 2>&1 || need_apt+=(curl)
  if [ "${#need_apt[@]}" -gt 0 ]; then
    sudo apt-get update -qq
    sudo "${apt_env[@]}" "${apt_get[@]}" install -y -qq "${need_apt[@]}"
  fi
  if [ -x /usr/sbin/iptables-legacy ]; then
    sudo update-alternatives --set iptables /usr/sbin/iptables-legacy >/dev/null
    sudo update-alternatives --set ip6tables /usr/sbin/ip6tables-legacy >/dev/null
  fi
  if ! command -v kubectl >/dev/null 2>&1; then
    kver="$(curl -sL https://dl.k8s.io/release/stable.txt)"
    curl -sSLo /tmp/kubectl "https://dl.k8s.io/release/${kver}/bin/linux/amd64/kubectl"
    sudo install -m 0755 /tmp/kubectl /usr/local/bin/kubectl && rm -f /tmp/kubectl
  fi
  # KIND v0.33.0 matches the pin in `.github/workflows/quickstart.yml`.
  if ! command -v kind >/dev/null 2>&1 || ! kind version | grep -q 'kind v0.33.0 '; then
    curl -fsSL --retry 5 --retry-delay 10 --retry-all-errors --connect-timeout 30 \
      https://github.com/kubernetes-sigs/kind/releases/download/v0.33.0/kind-linux-amd64 -o /tmp/kind
    echo 'aee6151561422756b764a4ae28e7f44cda5af5a9eead3cc9985112b1de8d8e0d  /tmp/kind' | sha256sum -c -
    chmod +x /tmp/kind
    sudo mv /tmp/kind /usr/local/bin/kind
  fi
  # Helm 3 with OCI support; `dev up` documents helm as a prerequisite.
  if ! command -v helm >/dev/null 2>&1 || ! helm version --short | grep -q '^v3.22.2'; then
    curl -fsSL --retry 5 --retry-delay 5 --retry-all-errors \
      https://get.helm.sh/helm-v3.22.2-linux-amd64.tar.gz -o /tmp/helm.tgz
    echo 'ceb5ab7ba9f8e973a79c23fe68b5932dbf4f943cb2de0679aaf54e68794a9ffd  /tmp/helm.tgz' | sha256sum -c -
    tar -xzf /tmp/helm.tgz -C /tmp
    sudo install -m 0755 /tmp/linux-amd64/helm /usr/local/bin/helm
    rm -rf /tmp/helm.tgz /tmp/linux-amd64
  fi
  if ! command -v docker >/dev/null 2>&1; then
    sudo install -m 0755 -d /etc/apt/keyrings
    if [ ! -f /etc/apt/keyrings/docker.gpg ]; then
      curl --retry 3 --retry-delay 5 -fsSL https://download.docker.com/linux/ubuntu/gpg \
        | sudo gpg --dearmor -o /etc/apt/keyrings/docker.gpg
      sudo chmod a+r /etc/apt/keyrings/docker.gpg
    fi
    if [ ! -f /etc/apt/sources.list.d/docker.list ]; then
      echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.gpg] https://download.docker.com/linux/ubuntu $(. /etc/os-release && echo "$VERSION_CODENAME") stable" \
        | sudo tee /etc/apt/sources.list.d/docker.list >/dev/null
    fi
    sudo apt-get update -qq
    sudo "${apt_env[@]}" "${apt_get[@]}" install -y -qq \
      docker-ce=5:28.5.2-1~ubuntu.24.04~noble \
      docker-ce-cli=5:28.5.2-1~ubuntu.24.04~noble \
      containerd.io \
      docker-buildx-plugin \
      docker-compose-plugin
    sudo mkdir -p /etc/docker
    sudo tee /etc/docker/daemon.json >/dev/null <<'EOF'
{
  "storage-driver": "fuse-overlayfs"
}
EOF
  fi
  sudo groupadd -f docker
  sudo usermod -aG docker ubuntu
else
  echo "warning: passwordless sudo unavailable; skipping system package setup (libssl-dev, lld, kubectl, docker)" >&2
fi

# 1. Materialize the pinned toolchain. rust-toolchain.toml selects the channel
#    plus the rustfmt and clippy components; invoking rustup here makes that
#    install explicit and fails loudly instead of on the first cargo call.
rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install
rustup target add wasm32-unknown-unknown
rustc --version
cargo --version

# Same flags as .github/workflows/ci.yml and the Cloud Agent note in AGENTS.md.
# Debuginfo and unstripped symbols exhaust RAM and disk on this workspace.
# Login shells pick these up from profile.d; this process exports them for the build below.
# Host-scoped so `hudson dev build-webapp` never passes an lld driver flag to the wasm linker.
if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
  sudo tee /etc/profile.d/navigator-cargo.sh >/dev/null <<'EOF'
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld -C strip=symbols"
EOF
  # Nested Docker on Cloud Agent VMs lacks xt_statistic / xt_multiport.
  # hudson reads this and switches KIND kube-proxy to nftables.
  sudo tee /etc/profile.d/navigator-kind-cloud.sh >/dev/null <<'EOF'
export NAVIGATOR_KIND_NO_HOSTPORT=1
EOF
fi
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld -C strip=symbols"

# 2. cargo-nextest — the workspace test runner named by the AGENTS.md
#    verification gate (`cargo nextest run --workspace`). The maintained
#    prebuilt binary drops straight into CARGO_HOME; skip when already present.
if ! cargo nextest --version >/dev/null 2>&1; then
  curl -LsSf https://get.nexte.st/latest/linux \
    | tar zxf - -C "${CARGO_HOME:-$HOME/.cargo}/bin"
fi
cargo nextest --version

# 2b. Dioxus CLI 0.7.10 — `hudson dev build-webapp` refuses any other version.
if ! command -v dx >/dev/null 2>&1 || ! dx --version | grep -q 'dioxus 0.7.10'; then
  tools="$(mktemp -d)"
  curl --fail --show-error --silent --location --retry 5 --retry-delay 2 --retry-all-errors \
    https://github.com/DioxusLabs/dioxus/releases/download/v0.7.10/dx-x86_64-unknown-linux-gnu.tar.gz \
    --output "$tools/dx.tar.gz"
  echo '4363e4ed2a3f1eb7f4d38d2d59aed59ce43271c44c16b425e92c89a64761fbe7'"  $tools/dx.tar.gz" | sha256sum --check --strict
  python3 - "$tools" <<'PYTHON'
import pathlib, sys, tarfile
tools = pathlib.Path(sys.argv[1])
with tarfile.open(tools / 'dx.tar.gz', 'r:gz') as archive:
    members = archive.getmembers()
    if len(members) != 1 or members[0].name != 'dx' or not members[0].isfile():
        raise SystemExit('unexpected Dioxus CLI archive layout')
    with (tools / 'dx').open('xb') as binary:
        binary.write(archive.extractfile(members[0]).read())
(tools / 'dx').chmod(0o700)
PYTHON
  # The prebuilt binary links glibc 2.39; older images (Ubuntu 22.04) build it.
  if "$tools/dx" --version >/dev/null 2>&1; then
    sudo install -m 0755 "$tools/dx" /usr/local/bin/dx
  else
    cargo install dioxus-cli --version 0.7.10 --locked
  fi
  rm -rf "$tools"
fi
dx --version

# 3. Warm the dependency graph and compile the workspace so a booting agent
#    starts on a ready target cache. Idempotent: a second run is up-to-date.
#    Cap parallelism on the small Cloud Agent VM; override with CARGO_BUILD_JOBS.
cargo fetch --locked
cargo build --workspace -j "${CARGO_BUILD_JOBS:-2}"

# 4. Put the workspace CLIs on PATH. Agents and `navigator validate` call
#    `navigator` and `hudson` directly; the copies come from this checkout's
#    debug build so a later `cargo build` of the same tree stays current only
#    after install is re-run. Login shells already search `/usr/local/bin`.
if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
  sudo install -m 0755 "$repo_root/target/debug/navigator" /usr/local/bin/navigator
  sudo install -m 0755 "$repo_root/target/debug/hudson" /usr/local/bin/hudson
else
  mkdir -p "$HOME/.local/bin"
  install -m 0755 "$repo_root/target/debug/navigator" "$HOME/.local/bin/navigator"
  install -m 0755 "$repo_root/target/debug/hudson" "$HOME/.local/bin/hudson"
fi
navigator --version
hudson --version

# 5. Cache the same Chrome for Testing pin `hudson dev browser-e2e` resolves.
#    The desktop Chrome on this VM is a different major version and ships
#    without chromedriver, so the harness cannot use it. The cache path matches
#    `deploy/src/devx/chrome.rs`.
chrome_pin="$(sed -n 's/^pub const CHROME_FOR_TESTING_VERSION: &str = "\(.*\)";/\1/p' \
  "$repo_root/deploy/src/devx/chrome.rs")"
if [ -z "$chrome_pin" ]; then
  echo "error: deploy/src/devx/chrome.rs has no CHROME_FOR_TESTING_VERSION pin" >&2
  exit 1
fi
cft_root="${NAVIGATOR_CHROME_CACHE_DIR:-$HOME/.cache/navigator/chrome-for-testing}/$chrome_pin"
chrome_bin="$cft_root/chrome-linux64/chrome"
driver_bin="$cft_root/chromedriver-linux64/chromedriver"
if [ ! -x "$chrome_bin" ] || [ ! -x "$driver_bin" ]; then
  mkdir -p "$cft_root"
  for stem in chrome chromedriver; do
    zip="$cft_root/${stem}-linux64.zip"
    url="https://storage.googleapis.com/chrome-for-testing-public/${chrome_pin}/linux64/${stem}-linux64.zip"
    curl --fail --show-error --location --retry 5 --retry-delay 2 --retry-all-errors \
      --output "$zip" "$url"
    unzip -q -o "$zip" -d "$cft_root"
    rm -f "$zip"
  done
  chmod 0755 "$chrome_bin" "$driver_bin"
fi
if [ ! -x "$chrome_bin" ] || [ ! -x "$driver_bin" ]; then
  echo "error: Chrome for Testing extraction did not produce $chrome_bin and $driver_bin" >&2
  exit 1
fi
"$chrome_bin" --version
"$driver_bin" --version
