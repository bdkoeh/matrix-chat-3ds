#!/bin/sh
# Builds the 3DS package inside the official devkitPro container (run from WSL).
cd "$(dirname "$0")" && docker run --rm -v "$PWD":/work -w /work devkitpro/devkitarm make "$@"
