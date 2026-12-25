#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
umask 077

scratch=$(mktemp -d)
cluster="navigator-release-$$"
created=false
operator_built=false
web_built=false
port_pid_file=.devx/navigator-forgejo-port-forward.pid
owns_forward=false
cleanup() {
    local result=$?
    trap - EXIT INT TERM
    if $created; then
        if ((result != 0)); then
            kubectl --context "kind-$cluster" -n navigator get pods,jobs,pvc \
                -o custom-columns=NAME:.metadata.name,UID:.metadata.uid,PHASE:.status.phase || true
        fi
        kind delete cluster --name "$cluster" --kubeconfig "$KUBECONFIG" || result=1
    fi
    if $owns_forward; then rm -f "$port_pid_file"; fi
    if $operator_built; then docker image rm "$operator_image" >/dev/null || result=1; fi
    if $web_built; then docker image rm "$web_image" >/dev/null || result=1; fi
    rm -rf "$scratch"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

for tool in cargo curl docker file git kind kubectl openssl shasum ssh-keygen; do
    command -v "$tool" >/dev/null || { echo "Missing required tool $tool" >&2; exit 1; }
done
printf 'Source %s\n' "$(git rev-parse HEAD)"
cargo --version
rustc --version
docker version --format 'Docker {{.Client.Version}} (server {{.Server.Version}})'
kind version
kubectl version --client
case "$(docker info --format '{{.OSType}}/{{.Architecture}}')" in
    linux/aarch64|linux/arm64) arch=arm64; target=aarch64-unknown-linux-musl ;;
    linux/x86_64|linux/amd64) arch=amd64; target=x86_64-unknown-linux-musl ;;
    *) echo 'The release proof requires an amd64 or arm64 Linux Docker engine' >&2; exit 1 ;;
esac
[[ ! -e "$port_pid_file" ]] || { echo 'Run from a fresh worktree without a Forgejo forward' >&2; exit 1; }
owns_forward=true

cue_version=v0.14.2
case "$(uname -s)/$(uname -m)" in
    Darwin/arm64) platform=darwin_arm64; cue_hash=71c3d5175dfa9caa48de3f86fdb128f8137f0c391a44221ae0e6b32bd2d894d5 ;;
    Darwin/x86_64) platform=darwin_amd64; cue_hash=0cd05e9753774d6590448ea52d58ad5e9701ab04fa95b1cd8fefce67c2d763e8 ;;
    Linux/aarch64) platform=linux_arm64; cue_hash=8066e452c6788d980422d5f6328a03cc6d55bf5033647f1ee48c092290a67830 ;;
    Linux/x86_64) platform=linux_amd64; cue_hash=de6bcd5a601ca53dde09de8e5f884a4bad23c91306f04ca6a6ce11dab48a8307 ;;
    *) echo 'Unsupported CUE host' >&2; exit 1 ;;
esac
mkdir "$scratch/bin"
curl -fsSL --retry 5 "https://github.com/cue-lang/cue/releases/download/$cue_version/cue_"$cue_version"_$platform.tar.gz" \
    -o "$scratch/cue.tgz"
printf '%s  %s\n' "$cue_hash" "$scratch/cue.tgz" | shasum -a 256 -c -
tar -xzf "$scratch/cue.tgz" -C "$scratch/bin" cue
export PATH="$scratch/bin:$PATH"
cue version
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --locked -p hudson --bin hudson ordered_release
cargo test --locked -p hudson --bin hudson a_dry_run_ship
NAVIGATOR_TEST_CUE="$scratch/bin/cue" cargo test --locked -p hudson --bin hudson \
    cue_ -- --include-ignored --nocapture
cargo build --locked -p hudson --bin hudson
hudson="$(pwd)/target/debug/hudson"

receiver="$scratch/hudson"
if [[ -n "${NAVIGATOR_SMOKE_RECEIVER_BINARY:-}" ]]; then
    cp "$NAVIGATOR_SMOKE_RECEIVER_BINARY" "$receiver"
    chmod 755 "$receiver"
else
    # The container owns its output and installs it executable.
    docker run --rm --platform "linux/$arch" \
        --mount "type=bind,src=$PWD,dst=/source,readonly" \
        --mount "type=bind,src=$scratch,dst=/output" -w /source \
        rust:1.98-bookworm bash -ec '
            apt-get update -qq
            apt-get install -y -qq --no-install-recommends musl-tools clang cmake pkg-config
            rustup target add "$1"
            CARGO_TARGET_DIR=/build CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 \
                cargo build --locked -p hudson --bin hudson --target "$1"
            install -m 755 "/build/$1/debug/hudson" /output/hudson
        ' bash "$target"
fi
receiver_format=$(file -b "$receiver")
printf 'Receiver %s\n' "$receiver_format"
if [[ "$receiver_format" != *ELF* ||
      ( "$receiver_format" != *'statically linked'* && "$receiver_format" != *'static-pie linked'* ) ]]; then
    echo 'Receiver must be a statically linked ELF executable' >&2
    exit 1
fi
case "$arch/$receiver_format" in
    arm64/*'ARM aarch64'*|amd64/*x86-64*) ;;
    *) echo "Receiver architecture does not match Docker $arch" >&2; exit 1 ;;
esac
export NAVIGATOR_SMOKE_RECEIVER_BINARY="$receiver"

postgres=$(awk '/newName:/ {name=$2} /digest: sha256:/ {print name "@" $2; exit}' k8s/postgres/kustomization.yaml)
forgejo=$(awk '/newName:/ {name=$2} /digest: sha256:/ {print name "@" $2; exit}' k8s/forgejo/kustomization.yaml)
for image in "$postgres" "$forgejo"; do
    docker pull --platform "linux/$arch" "$image"
    docker image inspect --format '{{.Os}}/{{.Architecture}} {{.Id}} {{json .RepoDigests}}' "$image"
done
docker run --rm --platform "linux/$arch" --network none \
    --mount "type=bind,src=$receiver,dst=/tmp/receiver,readonly" \
    --entrypoint /tmp/receiver "$postgres" --version
echo 'PASS: the static receiver executes in the PostgreSQL image before KIND boot'

commit=$(git rev-parse --short=12 HEAD)
web_image=${NAVIGATOR_KIND_RELEASE_WEB_IMAGE:-"$cluster/neon-server:$commit"}
if [[ -z "${NAVIGATOR_KIND_RELEASE_WEB_IMAGE:-}" ]]; then
    docker build --platform "linux/$arch" -f images/Containerfile.neon \
        --build-arg "RELEASE_TAG=$(sed -n '/^version = / {s/^version = "\(.*\)"/\1/p;q;}' Cargo.toml)" \
        --build-arg "GIT_SHA=$(git rev-parse HEAD)" --tag "$web_image" .
    web_built=true
fi
operator_image="$cluster/navigator-ops:$commit"
cat > "$scratch/bin/Containerfile" <<'EOF'
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --chmod=755 hudson /app/hudson
ENTRYPOINT ["/app/hudson"]
EOF
cp "$receiver" "$scratch/bin/hudson"
docker build --platform "linux/$arch" -f "$scratch/bin/Containerfile" --tag "$operator_image" "$scratch/bin"
operator_built=true
for image in "$web_image" "$operator_image"; do
    [[ "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" == "linux/$arch" ]]
    docker image inspect --format '{{.Id}} {{json .RepoTags}}' "$image"
done

export KUBECONFIG="$scratch/kubeconfig" NAVIGATOR_KIND_CLUSTER="$cluster"
export NAVIGATOR_KIND_WEB_PORT="${NAVIGATOR_KIND_WEB_PORT:-38080}"
unset NAVIGATOR_KIND_RELEASE_WEB_IMAGE NAVIGATOR_KIND_RELEASE_OPERATOR_IMAGE
node=kindest/node:v1.37.0@sha256:a1ed56cfb0e7b93589bdf97c8cd566405a265939e3620fc4f5de89adff580ae5
[[ -z "$(kind get clusters | awk -v name="$cluster" '$0 == name')" ]]
created=true
kind create cluster --name "$cluster" --image "$node" --config k8s/kind-forgejo-config.yaml \
    --kubeconfig "$KUBECONFIG" --wait 120s
printf 'KIND node %s\n' "$node"
kube=(kubectl --context "kind-$cluster" -n navigator)
"${kube[@]}" create namespace navigator
kind load docker-image --name "$cluster" "$web_image" "$operator_image"
release=( "$hudson" dev forgejo release --web-image "$web_image" --operator-image "$operator_image" )

real_kubectl=$(command -v kubectl)
mkdir "$scratch/trace"
cat > "$scratch/trace/kubectl" <<'EOF'
#!/usr/bin/env bash
for arg do
    if [[ "$arg" == apply ]]; then
        printf 'apply\n' >> "$NAVIGATOR_RELEASE_APPLY_TRACE"
        break
    fi
done
exec "$NAVIGATOR_RELEASE_REAL_KUBECTL" "$@"
EOF
chmod +x "$scratch/trace/kubectl"
if PATH="$scratch/trace:$PATH" NAVIGATOR_RELEASE_REAL_KUBECTL="$real_kubectl" \
    NAVIGATOR_RELEASE_APPLY_TRACE="$scratch/applies" \
    "${release[@]}" --failure manifest > "$scratch/rejected.log" 2>&1; then
    echo 'CUE accepted the invalid retention policy' >&2
    exit 1
fi
[[ ! -s "$scratch/applies" ]]
grep -F 'CUE rejected release' "$scratch/rejected.log"
[[ -z "$("${kube[@]}" get all,pvc,networkpolicy,configmap,secret -o name | awk '$0 != "configmap/kube-root-ca.crt"')" ]]
echo 'PASS: rejected CUE input caused zero applies'

if "${release[@]}" --failure migration > "$scratch/migration.log" 2>&1; then
    echo 'Navigator release ignored the failed migration' >&2
    exit 1
fi
grep -E '^PASS: KIND release|^Error: ordered release stopped' "$scratch/migration.log"
grep -qF 'ordered release stopped at NavigatorMigrations' "$scratch/migration.log"
[[ "$("${kube[@]}" get job navigator-migrate -o jsonpath='{.status.conditions[?(@.type=="Failed")].status}')" == True ]]
[[ -z "$("${kube[@]}" get deploy/navigator-web sts/navigator-forgejo --ignore-not-found -o name)" ]]
echo 'PASS: failed migration blocked Forgejo and application rollout'

"${release[@]}"
export NAVIGATOR_KIND_RELEASE_WEB_IMAGE="$web_image" NAVIGATOR_KIND_RELEASE_OPERATOR_IMAGE="$operator_image"
"$hudson" dev forgejo smoke
echo 'PASS: disposable KIND release and recovery proof'
