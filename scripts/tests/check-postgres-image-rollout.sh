#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/bin"

# Exercise the shipped script in a synthetic namespace without a Kubernetes context.
cat > "$scratch/bin/kubectl" <<'KUBE'
#!/usr/bin/env bash
set -euo pipefail
if [[ "$1" == kustomize ]]; then
  printf '  name: navigator-postgres-roles\n'
  exit 0
fi
[[ "$1" == --namespace && "$2" == example-staging ]]
shift 2
case "$1 $2" in
  'exec -i')
    case "${*: -1}" in
      *server_version_num*) sed -n 's/^ARG PG_MAJOR=//p' images/postgres/Containerfile ;;
      *pg_database*) echo navigator ;;
      *pg_available_extensions*) echo 3 ;;
      -At) grep -q 'REPEATABLE READ READ ONLY' ;;
    esac
    ;;
  'get pvc') echo synthetic-claim ;;
  'apply -f')
    printf '%s\n' "$(basename "$3")" >> "$CALLS"
    if [[ "$MODE" == forbidden ]]; then
      echo 'Forbidden' >&2
      exit 1
    fi
    if [[ "$(basename "$3")" == roles.yaml && "$(wc -l < "$CALLS")" -eq 1 ]]; then
      cp "$3" "$CALLS.first"
      echo 'net/http: TLS handshake timeout' >&2
      exit 1
    fi
    if [[ "$(basename "$3")" == roles.yaml ]]; then
      cmp "$3" "$CALLS.first"
      if [[ "$MODE" == resume ]]; then
        grep -q 'name: postgres-image-roles-123-1$' "$3"
      fi
    fi
    ;;
  'get jobs')
    case "$MODE" in
      resume) echo '{"items":[{"metadata":{"name":"postgres-image-backup-123-1"},"status":{"active":1}}]}' ;;
      conflict) echo '{"items":[{"metadata":{"name":"postgres-image-backup-456-1"},"status":{"active":1}}]}' ;;
      *) echo '{"items":[]}' ;;
    esac
    ;;
  'get job')
    if [[ "$MODE" == failed ]]; then
      echo '{"status":{"conditions":[{"type":"Failed","status":"True"}]}}'
    else
      echo '{"status":{"conditions":[{"type":"Complete","status":"True"}]}}'
    fi
    ;;
  'create job')
    [[ "$*" == *'--dry-run=client'* ]]
    if [[ "$MODE" == resume ]]; then
      [[ "$3" == postgres-image-backup-123-1 ]]
    fi
    printf 'kind: Job\n'
    ;;
  'set image'|'rollout status'|'delete configmap'|'delete job/'*) ;;
  'logs job/'*)
    if [[ "$*" == *'-c upload' ]]; then
      echo 'base backup 20261213T120000Z uploaded'
    else
      echo 'synthetic Job evidence'
    fi
    ;;
  *) printf 'unexpected kubectl command: %s\n' "$*" >&2; exit 1 ;;
esac
KUBE
# The registry reports the pinned image's major; PINNED_MAJOR overrides it.
cat > "$scratch/bin/docker" <<'REGISTRY'
#!/usr/bin/env bash
set -euo pipefail
[[ "$1 $2 $3" == 'buildx imagetools inspect' ]]
major=${PINNED_MAJOR:-$(sed -n 's/^ARG PG_MAJOR=//p' images/postgres/Containerfile)}
printf '{"linux/amd64":{"config":{"Labels":{"org.opencontainers.image.description":"PostgreSQL %s.1 with Apache AGE"}}}}\n' "$major"
REGISTRY
printf '#!/usr/bin/env bash\nexit 0\n' > "$scratch/bin/sleep"
chmod +x "$scratch/bin/kubectl" "$scratch/bin/sleep" "$scratch/bin/docker"
export PATH="$scratch/bin:$PATH"

CALLS="$scratch/retry" MODE=success bash scripts/postgres-image-rollout.sh example-staging staging 123-1 > "$scratch/result"
printf 'roles.yaml\nroles.yaml\nbackup.yaml\nrestore.yaml\n' > "$scratch/expected"
cmp "$scratch/expected" "$scratch/retry"
grep -q '^verified tier=staging ' "$scratch/result"

if CALLS="$scratch/permanent" MODE=forbidden bash scripts/postgres-image-rollout.sh example-staging staging 123-2   > "$scratch/forbidden" 2>&1; then
  echo 'forbidden Kubernetes request succeeded' >&2
  exit 1
fi
[[ $(wc -l < "$scratch/permanent") -eq 1 ]]
grep -q Forbidden "$scratch/forbidden"

if CALLS="$scratch/failed-job" MODE=failed bash scripts/postgres-image-rollout.sh example-staging staging 123-3   > "$scratch/failure" 2>&1; then
  echo 'failed PostgreSQL Job did not stop the rollout' >&2
  exit 1
fi
grep -q 'Job postgres-image-roles-123-3 failed' "$scratch/failure"
grep -q 'synthetic Job evidence' "$scratch/failure"
! grep -q '^backup.yaml$' "$scratch/failed-job"

CALLS="$scratch/resume" MODE=resume bash scripts/postgres-image-rollout.sh example-staging staging 123-4 > "$scratch/resumed"
cmp "$scratch/expected" "$scratch/resume"
grep -q 'Resuming PostgreSQL rollout Jobs for 123-1' "$scratch/resumed"
grep -q '^verified tier=staging ' "$scratch/resumed"

if CALLS="$scratch/conflict-calls" MODE=conflict bash scripts/postgres-image-rollout.sh example-staging staging 123-5   > "$scratch/conflict" 2>&1; then
  echo 'concurrent PostgreSQL rollout was accepted' >&2
  exit 1
fi
grep -q 'Another PostgreSQL image rollout has active Jobs' "$scratch/conflict"
[[ ! -e "$scratch/conflict-calls" ]]

# A recipe major that lands before its published pin never rolls the older pin.
if CALLS="$scratch/older-pin" MODE=success PINNED_MAJOR=1 bash scripts/postgres-image-rollout.sh example-staging staging 123-6 \
  > "$scratch/older" 2>&1; then
  echo 'an older pinned major was rolled onto newer data' >&2
  exit 1
fi
grep -q 'The pin is PostgreSQL 1, not ' "$scratch/older"
[[ ! -e "$scratch/older-pin" ]]

# The release identity can only create new objects under ship/.
cat > "$scratch/bin/gcloud" <<'CLOUD'
#!/usr/bin/env bash
set -euo pipefail
[[ "$*" == 'auth print-access-token' ]]
printf 'synthetic-token\n'
CLOUD
cat > "$scratch/bin/curl" <<'UPLOAD'
#!/usr/bin/env bash
set -euo pipefail
IFS= read -r header
[[ "$header" == 'Authorization: Bearer synthetic-token' ]]
for endpoint; do :; done
[[ "$endpoint" == "https://storage.googleapis.com/upload/storage/v1/b/example-logs/o?uploadType=media&name=$EXPECTED_OBJECT&ifGenerationMatch=0" ]]
UPLOAD
chmod +x "$scratch/bin/gcloud" "$scratch/bin/curl"
EXPECTED_OBJECT=ship%2Fpostgres-rollout%2F123-1-staging.log \
  LOG_SINK=gs://example-logs LOG_FILE="$scratch/result" GITHUB_RUN_ID=123 GITHUB_RUN_ATTEMPT=1 \
  bash scripts/postgres-image-rollout-evidence.sh staging
EXPECTED_OBJECT=ship%2Fci%2Fpostgres-rollout%2F123-2-production.log \
  LOG_SINK=gs://example-logs/ci/ LOG_FILE="$scratch/result" GITHUB_RUN_ID=123 GITHUB_RUN_ATTEMPT=2 \
  bash scripts/postgres-image-rollout-evidence.sh production

EXPECTED_OBJECT=ship%2Fstaging-e2e%2F123-1.tar.gz \
  LOG_SINK=gs://example-logs LOG_FILE="$scratch/result" \
  bash scripts/publish-private-ship-evidence.sh staging-e2e 123-1.tar.gz application/gzip
