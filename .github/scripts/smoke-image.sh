#!/usr/bin/env bash
# Run from the repository root with a locally loaded release image.
set -euo pipefail
image=${1:?expected image name}
arch=${2:?expected Docker architecture}
[[ $(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$image") == "linux/$arch" ]]

tmp=$(mktemp -d)
container=
cleanup() {
  if [[ -n "$container" ]]; then
    docker logs "$container" || true
    docker rm -f "$container" >/dev/null || true
  fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT

# Keep the fixture readable by the image's nonroot user, with no host writes.
book='books/Test [TESTBOOK01]'
mkdir -p "$tmp/$book"
cp tests/fixtures/sample.db "$tmp/"
cp tests/fixtures/tiny.m4b "$tmp/$book/"
chmod -R a+rX "$tmp"
container=$(docker run -d --read-only --tmpfs /cache:mode=1777 \
  -v "$tmp:/data:ro" -p 127.0.0.1::8080 \
  -e LIBATION_DB=/data/sample.db -e LIBATION_BOOKS=/data/books "$image")
base="http://$(docker port "$container" 8080/tcp)"
curl -fsS --retry 8 --retry-connrefused --retry-delay 1 --max-time 5 \
  "$base/healthz" | grep -Fx ok
curl -fsS --max-time 10 "$base/books/B08G9RZBTT" | grep -F 'Project Hail Mary' >/dev/null
curl -fsS --max-time 10 "$base/books/TESTBOOK01/download/tiny.m4b" | cmp tests/fixtures/tiny.m4b -
