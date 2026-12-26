#!/bin/sh
# Starts (or restarts) the "friend" chat partner for the LAN test server. Run from WSL.
#   sh tools/friend-bot.sh         start in the background
#   sh tools/friend-bot.sh logs    show what it has seen
#   sh tools/friend-bot.sh stop
set -e
cd "$(dirname "$0")/.."
case "$1" in
  logs) docker logs --tail 40 mxtest-friend; exit 0 ;;
  stop) docker rm -f mxtest-friend >/dev/null 2>&1 || true; exit 0 ;;
esac
docker image inspect mxtest-nio >/dev/null 2>&1 || docker build -q -t mxtest-nio tools/nio
docker rm -f mxtest-friend >/dev/null 2>&1 || true
docker run -d --name mxtest-friend --network host \
  -v "$PWD/test-accounts.local.json":/accounts.json:ro \
  -v "$PWD/tools/nio/friend.py":/friend.py:ro \
  -v mxtest-friend-store:/store mxtest-nio python -u /friend.py >/dev/null
sleep 6
docker logs --tail 5 mxtest-friend
