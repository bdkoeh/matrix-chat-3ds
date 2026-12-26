#!/bin/sh
# Starts the throwaway Synapse homeserver used by the core's tests (if it is not already
# running). Everything it creates is named mxtest-*. It listens on 127.0.0.1:18008 only.
#   sh tools/test-synapse.sh          start if needed
#   sh tools/test-synapse.sh reset    delete it and its data, then start fresh
#   sh tools/test-synapse.sh stop     delete it and its data
set -e
IMAGE=matrixdotorg/synapse:latest
if [ "$1" = "reset" ] || [ "$1" = "stop" ]; then
  docker rm -f mxtest-synapse mxtest-nio >/dev/null 2>&1 || true
  docker volume rm mxtest-synapse-data >/dev/null 2>&1 || true
  [ "$1" = "stop" ] && exit 0
fi
if ! docker volume inspect mxtest-synapse-data >/dev/null 2>&1; then
  docker volume create mxtest-synapse-data >/dev/null
  docker run --rm -v mxtest-synapse-data:/data -e SYNAPSE_SERVER_NAME=mxtest.localhost \
    -e SYNAPSE_REPORT_STATS=no "$IMAGE" generate >/dev/null
  docker run --rm -v mxtest-synapse-data:/data --entrypoint sh "$IMAGE" -c 'cat >> /data/homeserver.yaml <<CFG

# --- test settings: no rate limits ---
rc_message: {per_second: 10000, burst_count: 10000}
rc_registration: {per_second: 10000, burst_count: 10000}
rc_login:
  address: {per_second: 10000, burst_count: 10000}
  account: {per_second: 10000, burst_count: 10000}
  failed_attempts: {per_second: 10000, burst_count: 10000}
rc_joins:
  local: {per_second: 10000, burst_count: 10000}
  remote: {per_second: 10000, burst_count: 10000}
rc_joins_per_room: {per_second: 10000, burst_count: 10000}
rc_invites:
  per_room: {per_second: 10000, burst_count: 10000}
  per_user: {per_second: 10000, burst_count: 10000}
  per_issuer: {per_second: 10000, burst_count: 10000}
rc_room_creation: {per_second: 10000, burst_count: 10000}
rc_key_requests: {per_second: 10000, burst_count: 10000}
CFG'
fi
if [ -z "$(docker ps -q -f name='^mxtest-synapse$')" ]; then
  docker rm -f mxtest-synapse >/dev/null 2>&1 || true
  docker run -d --name mxtest-synapse -v mxtest-synapse-data:/data -p 127.0.0.1:18008:8008 "$IMAGE" >/dev/null
fi
i=0
until docker exec mxtest-synapse curl -fsS http://localhost:8008/_matrix/client/versions >/dev/null 2>&1; do
  i=$((i+1))
  if [ $i -gt 60 ]; then echo "Synapse did not start"; docker logs --tail 30 mxtest-synapse; exit 1; fi
  sleep 1
done
echo "Synapse ready: $(docker exec mxtest-synapse curl -fsS http://localhost:8008/_synapse/admin/v1/server_version)"
