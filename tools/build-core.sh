#!/bin/sh
# Cross-compiles the encryption library (core/) for the 3DS and copies the result to
# lib/libmxcore.a. Run from WSL. Uses Docker volumes for Cargo's caches so repeat
# builds are fast.
set -e
cd "$(dirname "$0")/.."
docker run --rm -v "$PWD":/work -v mx3ds-cargo:/opt/cargo/registry -v mx3ds-target:/target \
  -e CARGO_TARGET_DIR=/target -w /work/core mx3ds-build sh -c '
    cargo build --release -Z build-std=std,panic_abort --target armv6k-nintendo-3ds &&
    mkdir -p /work/lib && cp /target/armv6k-nintendo-3ds/release/libmxcore.a /work/lib/ &&
    rm -f /work/matrix-chat-3ds.elf && ls -la /work/lib/libmxcore.a'
