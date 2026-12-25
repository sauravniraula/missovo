#!/bin/sh
# Runs the end-to-end tests against mail servers in Docker, then removes them.
# Arguments go to the test runner, for example: scripts/e2e.sh attachments
set -eu
cd "$(dirname "$0")/../../.."

clean_up() {
    docker rm --force --volumes missovo-e2e-test missovo-e2e-offline missovo-e2e-smtp >/dev/null 2>&1 || true
}
trap clean_up EXIT
trap 'exit 130' INT TERM

docker info >/dev/null 2>&1 || {
    echo "Docker is not running." >&2
    exit 1
}
cargo test -p missovo-e2e --no-fail-fast -- --ignored "$@"
