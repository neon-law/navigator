#!/usr/bin/env bash
# Build and test the rehearsal images from a verified PostgreSQL 16 source.
set -euo pipefail
cd "$(dirname "$0")"
source_image=${1:?Pass the verified PostgreSQL 16 image by digest}
target_image=${2:-navigator-postgres:pg18-rehearsal}
bridge_image=${3:-navigator-postgres:pg16-pg18-rehearsal}
if [[ ! "$source_image" =~ ^ghcr\.io/neon-law/navigator/postgres@sha256:[0-9a-f]{64}$ ]]; then
  echo 'Pass an immutable Navigator PostgreSQL image reference.' >&2
  exit 2
fi
if [[ "$target_image" == "$bridge_image" ]]; then
  echo 'Use separate rehearsal tags for the target and bridge.' >&2
  exit 2
fi

docker build \
  --build-arg PG_MAJOR=18 \
  --build-arg PG_VERSION=18.7 \
  --build-arg PG_DIGEST=sha256:e742a2668255221388004f3a42b6150a2103f5054ab3a4a93ae9e4f01e551c35 \
  --build-arg AGE_VERSION=1.8.0 \
  --build-arg AGE_SHA512=8103dc6a4daec0441c2bdfe4e456be619d04526efa5c4e1a5148a29d7e6359e5df7d9a1fabbc6a6a08f6229c4d6f8634b7bf3554eca8ffb58550382542279866 \
  --build-arg PGVECTOR_VERSION=1.0.0 \
  --build-arg PGVECTOR_SHA256=4c51677b5620bce4544f06b34e354805ce05662be58927ae6119ce54c4d15952 \
  --build-arg POSTGIS_PACKAGE_VERSION=3.7.0+dfsg-3.pgdg12+1 \
  -f Containerfile -t "$target_image" .
bash tests/major-upgrade.sh "$source_image" "$target_image" "$bridge_image"
docker image inspect "$target_image" "$bridge_image" --format '{{.Id}} {{.Os}}/{{.Architecture}} {{.RepoTags}}'
