#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/bin"
export PATH="$scratch/bin:$PATH"
export CALLS="$scratch/calls"

cat > "$scratch/bin/psql" <<'SQL'
#!/bin/sh
case "${SLOT_STATE:?}" in
  unavailable) exit 1 ;;
  absent) exit 0 ;;
  *) printf '%s\n' "$SLOT_STATE" ;;
esac
SQL
cat > "$scratch/bin/mkdir" <<'MKDIR'
#!/bin/sh
exit 0
MKDIR
cat > "$scratch/bin/pg_receivewal" <<'RECEIVE'
#!/bin/sh
printf '%s\n' "$*" >> "$CALLS"
RECEIVE
chmod +x "$scratch/bin/"*

receiver=k8s/postgres/backup/scripts/receive-wal.sh
for state in lost unavailable; do
  if SLOT_STATE="$state" sh "$receiver" > "$scratch/output" 2>&1; then
    echo "receiver admitted $state slot state" >&2
    exit 1
  fi
  test ! -e "$CALLS"
  if [ "$state" = lost ]; then
    grep -q 'postgres_wal_slot_invalidated' "$scratch/output"
  else
    grep -q 'postgres_wal_slot_probe_failed' "$scratch/output"
  fi
done

for state in absent usable; do
  SLOT_STATE="$state" sh "$receiver"
  test "$(wc -l < "$CALLS" | tr -d ' ')" = 2
  grep -q -- '--create-slot' "$CALLS"
  grep -q -- '--synchronous' "$CALLS"
  rm "$CALLS"
done
