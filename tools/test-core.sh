#!/bin/sh
# Runs the core's host test suite against a throwaway Synapse homeserver. Run from WSL:
#   sh tools/test-core.sh                 everything
#   sh tools/test-core.sh stage2          one test file (stage1, stage2, stage3, interop)
#   sh tools/test-core.sh stage2 rotation only its tests whose name contains "rotation"
#   sh tools/test-core.sh --check         just compile-check the core for the PC
# See docs/core-testing.md.
set -e
cd "$(dirname "$0")/.."
RUN="docker run --rm -v $PWD:/work -v mx3ds-cargo:/opt/cargo/registry -v mxtest-target:/target -e CARGO_TARGET_DIR=/target -w /work/core"
if [ "$1" = "--check" ]; then
  exec $RUN mx3ds-build cargo check --tests
fi
WHICH="--tests"
case "$1" in stage1|stage2|stage3|interop) WHICH="--test $1"; shift;; esac
sh tools/test-synapse.sh
SECRET=$(docker exec mxtest-synapse sh -c "sed -n 's/^registration_shared_secret: *//p' /data/homeserver.yaml" | tr -d "\"'\r")

# The independent client (matrix-nio) used for the interoperability tests.
docker build -q -t mxtest-nio tools/nio >/dev/null
docker rm -f mxtest-nio >/dev/null 2>&1 || true
STAMP=$(date +%s)
BOT="niobot$STAMP"
SAS="niosas$STAMP"
docker run -d --name mxtest-nio --network container:mxtest-synapse \
  -e MXTEST_HS=http://localhost:8008 -e MXTEST_SECRET="$SECRET" -e MXTEST_BOT="$BOT" \
  -e MXTEST_SAS_USER="$SAS" mxtest-nio >/dev/null

set +e
$RUN --network container:mxtest-synapse -e MXTEST_HS=http://localhost:8008 -e MXTEST_SECRET="$SECRET" \
  -e MXTEST_BOT="@$BOT:mxtest.localhost" -e MXTEST_SAS_USER="$SAS" mx3ds-build cargo test $WHICH -- --test-threads=1 "$@"
STATUS=$?
set -e
if [ $STATUS -ne 0 ]; then
  echo "---- last lines of the nio bot's log ----"
  docker logs --tail 40 mxtest-nio 2>&1 || true
fi
docker rm -f mxtest-nio >/dev/null 2>&1 || true
exit $STATUS
