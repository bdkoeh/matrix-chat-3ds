#!/bin/sh
# Copies the tracked files of this repository into a separate checkout of the public
# repository, then refuses to continue if any private wording is found there.
# Usage: sh tools/export-public.sh /path/to/public-checkout
# The list of forbidden words lives outside the repository, one regular expression per
# line, in the file named by PUBLIC_DENYLIST (default: ../matrix-chat-3ds.denylist).
set -e
cd "$(dirname "$0")/.."
DEST="${1:?usage: export-public.sh /path/to/public-checkout}"
DENY="${PUBLIC_DENYLIST:-../matrix-chat-3ds.denylist}"
[ -d "$DEST/.git" ] || { echo "$DEST is not a git checkout"; exit 1; }
[ -f "$DENY" ] || { echo "missing denylist $DENY"; exit 1; }
[ -z "$(git status --porcelain)" ] || { echo "commit your changes first"; exit 1; }
find "$DEST" -mindepth 1 -maxdepth 1 ! -name .git -exec rm -rf {} +
git archive HEAD | tar -x -C "$DEST"
if grep -rInEi -f "$DENY" "$DEST" --exclude-dir=.git --exclude=cacert.pem --exclude=Cargo.lock; then
  echo "PRIVATE WORDING FOUND: fix it here, commit, and run again"; exit 1
fi
echo "clean: review 'git -C $DEST status', then commit and push there"
