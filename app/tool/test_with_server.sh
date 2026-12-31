#!/usr/bin/env bash
# Runs login and sync of this app against a real Lied (#162), in throwaway
# containers.
#
#   test_with_server.sh <image of lied-server>
set -euo pipefail
cd "$(dirname "$0")/.."
image="$1"
name="lied-app-test-$$"
export LIED_TEST_ADMIN=root LIED_TEST_PASSWORD="throwaway admin password"

cleanup() {
  status=$?
  if [ "$status" != 0 ]; then docker logs "$name-server" 2>&1 | tail -20 || true; fi
  docker rm -fv "$name-server" "$name-postgres" "$name-storage" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
}
trap cleanup EXIT

docker network create "$name" >/dev/null
docker run -d --name "$name-postgres" --network "$name" --tmpfs /var/lib/postgresql/data \
  -e POSTGRES_USER=lied -e POSTGRES_PASSWORD=lied -e POSTGRES_DB=lied \
  postgres:16-alpine >/dev/null
# The image the server's own tests use (lied/tests/common).
docker run -d --name "$name-storage" --network "$name" --tmpfs /data --user 0:0 \
  -e RUSTFS_ACCESS_KEY=lied -e RUSTFS_SECRET_KEY=liedsecret \
  -e RUSTFS_VOLUMES=/data -e RUSTFS_ADDRESS=:9000 \
  rustfs/rustfs:1.0.5 >/dev/null

wait_for() {
  for _ in $(seq 60); do
    if "$@" >/dev/null 2>&1; then return; fi
    sleep 0.5
  done
  echo "gave up waiting for: $*" >&2
  exit 1
}
# Over TCP: while it prepares the database, it answers on the socket only.
wait_for docker exec "$name-postgres" pg_isready -h 127.0.0.1 -U lied
wait_for docker exec "$name-storage" curl -fsS http://127.0.0.1:9000/health/ready

settings=(
  -e LIED_BIND_ADDR=0.0.0.0:8080
  -e "LIED_DATABASE_URL=postgres://lied:lied@$name-postgres:5432/lied"
  -e "LIED_S3_ENDPOINT=http://$name-storage:9000"
  -e LIED_S3_ACCESS_KEY_ID=lied -e LIED_S3_SECRET_ACCESS_KEY=liedsecret
  -e LIED_JWT_SIGNING_KEY=only-for-this-test-0123456789abcdef
)
docker run -d --name "$name-server" --network "$name" -p 127.0.0.1::8080 \
  "${settings[@]}" "$image" >/dev/null
LIED_TEST_SERVER="http://$(docker port "$name-server" 8080/tcp | head -1)"
export LIED_TEST_SERVER
wait_for curl -fsS "$LIED_TEST_SERVER/readyz"
echo "$LIED_TEST_PASSWORD" | docker run --rm -i --network "$name" "${settings[@]}" \
  "$image" create-admin --username "$LIED_TEST_ADMIN" --display-name Root >/dev/null

flutter test test/real_server_test.dart
