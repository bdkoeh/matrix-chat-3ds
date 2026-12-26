#!/bin/sh
# Builds matrix-chat-3ds.cia (the HOME Menu installable) from an existing build. Run from
# WSL (Ubuntu 24.04 or newer) after build.sh. Needs makerom and bannertool in tools/bin
# (not committed):
#   makerom     https://github.com/3DSGuy/Project_CTR/releases  (makerom-v0.19.0, ubuntu)
#   bannertool  https://github.com/carstene1ns/3ds-bannertool/releases  (1.2.3, linux)
set -e
cd "$(dirname "$0")/.."
T=$(mktemp -d)
cp tools/bin/makerom "$T/makerom"
cp tools/bin/bannertool-*-linux/bannertool "$T/bannertool"
chmod +x "$T/makerom" "$T/bannertool"
mkdir -p build
"$T/bannertool" makebanner -i meta/banner.png -a meta/audio.wav -o build/banner.bnr
"$T/makerom" -f cia -o matrix-chat-3ds.cia -elf matrix-chat-3ds.elf -rsf meta/app.rsf \
  -icon matrix-chat-3ds.smdh -banner build/banner.bnr -exefslogo -target t \
  -major 0 -minor 1 -micro 0 -DAPP_ROMFS="$PWD/romfs"
rm -rf "$T"
ls -la matrix-chat-3ds.cia
