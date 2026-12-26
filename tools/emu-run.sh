#!/bin/sh
# Usage (Git Bash on Windows): sh tools/emu-run.sh OUT.png '{"homeserver":...}' [wait-seconds]
# Writes the given autologin.json into the emulator's SD card, runs the package in the
# Azahar emulator and saves a picture of both screens. Pass '' to remove autologin.json.
# Set AZAHAR_DIR to the folder holding azahar.exe (a portable install with a "user" folder).
set -e
cd "$(dirname "$0")/.."
: "${AZAHAR_DIR:?set AZAHAR_DIR to the folder holding azahar.exe}"
SD="$(cygpath -u "$AZAHAR_DIR")/user/sdmc/3ds/matrix-chat-3ds"
export AZAHAR_DIR="$(cygpath -w "$AZAHAR_DIR")"
mkdir -p "$SD"
if [ -n "$2" ]; then printf '%s' "$2" > "$SD/autologin.json"; else rm -f "$SD/autologin.json"; fi
powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/emu-shot.ps1 -Out "$1" -Wait "${3:-8}"
echo "--- log"; cat "$SD/log.txt" 2>/dev/null | tail -15
