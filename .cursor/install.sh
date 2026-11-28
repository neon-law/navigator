#!/usr/bin/env bash
# Idempotent Cloud Agent bootstrap for the Neon Law Navigator workspace.
#
# PostgreSQL is the storage authority. `.cursor/start.sh` runs the disposable
# test server from the pinned `navigator/postgres` image. This script installs
# Docker so that container can start, plus the Rust toolchain. It does not
# install kind or helm, and it does not create a cluster.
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
  fi
  sudo mkdir -p /etc/docker
  sudo tee /etc/docker/daemon.json >/dev/null <<'EOF'
{
  "storage-driver": "fuse-overlayfs"
}
EOF
  sudo groupadd -f docker
  sudo usermod -aG docker ubuntu
else
  echo "warning: passwordless sudo unavailable; skipping system package setup (libssl-dev, lld, kubectl, docker)" >&2
fi

# 1. Materialize the pinned toolchain. rust-toolchain.toml selects the channel
#    plus the rustfmt and clippy components; invoking rustup here makes that
#    install explicit and fails loudly instead of on the first cargo call.
rustup show active-toolchain >/dev/null 2>&1 || rustup toolchain install
rustc --version
cargo --version

# Same flags as .github/workflows/ci.yml and the Cloud Agent note in AGENTS.md.
# Debuginfo and unstripped symbols exhaust RAM and disk on this workspace.
# Login shells pick these up from profile.d; this process exports them for the build below.
if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
  sudo tee /etc/profile.d/navigator-cargo.sh >/dev/null <<'EOF'
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
export RUSTFLAGS="${RUSTFLAGS:--C link-arg=-fuse-ld=lld -C strip=symbols}"
EOF
fi
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_PROFILE_TEST_DEBUG=0
export RUSTFLAGS="${RUSTFLAGS:--C link-arg=-fuse-ld=lld -C strip=symbols}"

# 2. cargo-nextest — the workspace test runner named by the AGENTS.md
#    verification gate (`cargo nextest run --workspace`). The maintained
#    prebuilt binary drops straight into CARGO_HOME; skip when already present.
if ! cargo nextest --version >/dev/null 2>&1; then
  curl -LsSf https://get.nexte.st/latest/linux \
    | tar zxf - -C "${CARGO_HOME:-$HOME/.cargo}/bin"
fi
cargo nextest --version

# 3. Warm the dependency graph and compile the workspace so a booting agent
#    starts on a ready target cache. Idempotent: a second run is up-to-date.
#    Cap parallelism on the small Cloud Agent VM; override with CARGO_BUILD_JOBS.
cargo fetch --locked
cargo build --workspace -j "${CARGO_BUILD_JOBS:-2}"
