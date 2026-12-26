# Testing the core

The core (`core/`) is tested on a PC against a real, throwaway Matrix homeserver, and
against an independent Matrix client, without a 3DS.

## Running

From WSL (Ubuntu), with Docker:

    sh tools/test-core.sh                  # everything (about 1.5 minutes after the first run)
    sh tools/test-core.sh stage2           # one file: stage1, stage2, stage3 or interop
    sh tools/test-core.sh stage2 rotation  # only that file's tests whose name contains "rotation"
    sh tools/test-core.sh --check          # only compile-check the core for the PC

From Windows Git Bash:

    MSYS_NO_PATHCONV=1 wsl -d Ubuntu-24.04 -- sh /mnt/c/path/to/matrix-chat-3ds/tools/test-core.sh

The script

1. starts Synapse (`matrixdotorg/synapse`) in the container `mxtest-synapse` if it is not
   running (data in the volume `mxtest-synapse-data`, reachable only on `127.0.0.1:18008`,
   rate limits off, users created with the admin registration API);
2. builds and starts `mxtest-nio`, a container with matrix-nio 0.25.2 + libolm
   (`tools/nio/bot.py`), the independent client;
3. runs `cargo test` inside the `mx3ds-build` image (build output in the volume
   `mxtest-target`), on the same network as Synapse.

`sh tools/test-synapse.sh stop` removes the server and its data; `reset` starts it fresh.
The server keeps the users and rooms of earlier runs; every run uses new user names.

## What is covered

The tests live in `core/tests/`. `common/mod.rs` is a stand-in for the 3DS shell: it polls
lane 0 and lane 1, performs the HTTP requests, feeds the answers back with the current
time, and keeps the latest store, using only the JSON interface in `docs/core-api.md`.

- `stage1.rs` unencrypted client: login errors, login, restart from the store, logout;
  invites (accept, decline), room names, previews, unread counts, read receipts, typing,
  local echo, placeholders for photos and files, edits, deletions, network failure and
  recovery, being removed from a room; paging back through 75 messages with `load_older`.
- `stage2.rs` encryption between core instances: published keys checked on the server
  (signatures verified independently, 50 one-time keys, fallback key, topping up); an
  encrypted room in both directions with restarts in the middle, rotation after the
  message limit, a member who joins later, a member who leaves, a second device that
  signs in later and signs out again; a message that is undecryptable until its key
  arrives.
- `stage3.rs` emoji verification between two devices of one account (both directions,
  declining, "they don't match"), and the `verified` flag following cross-signing.
- `interop.rs` against matrix-nio: nio sends first and the core decrypts; the core
  answers and nio decrypts; the core sends first (after a restart) and nio decrypts; a
  three-way room; emoji verification started by nio.

## Notes for the shell

- Call `mx_take_store` after every `mx_on_response` (and save what it returns). After a
  sync that delivered device-to-device messages (room keys), the core does not ask for the
  next `/sync` until the store has been taken: the server deletes those messages as soon
  as the next sync starts, so the keys must be on their way to the SD card first.
- `verification` in the snapshot has one extra field, `reason` (text, or null), filled
  when the phase is `cancelled`.
- A finished (`done`) or `cancelled` verification stays in the snapshot until any of
  `verify_accept`, `verify_confirm` or `verify_cancel` is sent; then it becomes null.
- `verify_cancel` while the emoji are showing means "they don't match".
