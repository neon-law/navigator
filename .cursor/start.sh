#!/usr/bin/env bash
# Per-boot Docker daemon and the disposable PostgreSQL test server.
#
# Cursor Cloud VMs use tini as PID 1, so `service docker start` / systemd
# units never run. Start dockerd directly, then the pinned `navigator/postgres`
# image on 127.0.0.1:25432 — the same fixture CI uses for covered tests.
# Login shells export NAVIGATOR_TEST_POSTGRES_PORT from profile.d.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

sudo tee /etc/profile.d/navigator-test-postgres.sh >/dev/null <<'EOF'
export NAVIGATOR_TEST_POSTGRES_PORT=25432
export NAVIGATOR_TEST_POSTGRES_DATABASE=smoke
EOF
sudo tee /etc/profile.d/navigator-kind-cloud.sh >/dev/null <<'EOF'
export NAVIGATOR_KIND_NO_HOSTPORT=1
EOF

docker_ready() {
  sudo docker info >/dev/null 2>&1
}

wait_for_docker() {
  local i
  for i in $(seq 1 40); do
    if docker_ready; then
      return 0
    fi
    sleep 1
  done
  return 1
}

expose_docker_socket() {
  # Group membership from `usermod -aG docker` does not apply to this session.
  sudo chmod 666 /var/run/docker.sock
}

sudo mkdir -p /var/log /var/run

if docker_ready; then
  expose_docker_socket
  echo "dockerd already ready ($(docker info --format '{{.ServerVersion}}'), $(docker info --format '{{.Driver}}'))"
else
  if [ -f /var/run/docker.pid ]; then
    oldpid="$(sudo cat /var/run/docker.pid 2>/dev/null || true)"
    if [ -n "${oldpid}" ] && [ -d "/proc/${oldpid}" ]; then
      echo "dockerd pid ${oldpid} is running; waiting for the API" >&2
      if ! wait_for_docker; then
        echo "error: dockerd pid ${oldpid} did not become ready" >&2
        sudo tail -50 /var/log/dockerd.log >&2 || true
        exit 1
      fi
    else
      sudo rm -f /var/run/docker.pid
    fi
  fi
  if ! docker_ready; then
    sudo sh -c 'nohup dockerd --host=unix:///var/run/docker.sock >/var/log/dockerd.log 2>&1 &'
    if ! wait_for_docker; then
      echo "error: dockerd did not become ready" >&2
      sudo tail -50 /var/log/dockerd.log >&2 || true
      exit 1
    fi
  fi
  expose_docker_socket
  echo "dockerd ready ($(docker info --format '{{.ServerVersion}}'), $(docker info --format '{{.Driver}}'))"
fi

postgres_image="$(awk '/newName:/ {name=$2} /digest: sha256:/ {print name "@" $2; exit}' k8s/postgres/kustomization.yaml)"
if [ -z "$postgres_image" ]; then
  echo "error: k8s/postgres/kustomization.yaml has no pinned postgres image" >&2
  exit 1
fi

if docker inspect test-postgres >/dev/null 2>&1; then
  docker start test-postgres >/dev/null
else
  docker run -d --name test-postgres --shm-size=256m -p 127.0.0.1:25432:5432 \
    -e POSTGRES_PASSWORD=synthetic -e POSTGRES_DB=smoke \
    "$postgres_image" postgres -c max_locks_per_transaction=1024 >/dev/null
fi

schema_ready=false
for _ in $(seq 1 60); do
  if docker exec test-postgres pg_isready -U postgres -d smoke >/dev/null 2>&1 \
      && docker exec test-postgres psql -U postgres -d smoke -tAc \
        "SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'firm'" \
        | grep -qx 1; then
    schema_ready=true
    break
  fi
  if docker exec test-postgres pg_isready -U postgres -d smoke >/dev/null 2>&1 \
      && docker exec -i test-postgres psql -U postgres -d smoke -v ON_ERROR_STOP=1 \
        < store/postgres/schema.sql >/dev/null; then
    schema_ready=true
    break
  fi
  sleep 1
done

if [ "$schema_ready" != true ]; then
  echo "error: disposable PostgreSQL did not accept the schema" >&2
  docker logs test-postgres >&2 || true
  exit 1
fi

echo "disposable PostgreSQL ready on 127.0.0.1:25432"
