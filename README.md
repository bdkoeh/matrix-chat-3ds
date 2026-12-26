# Matrix Chat 3DS

An unofficial, end-to-end encrypted [Matrix](https://matrix.org) chat client for
Nintendo 3DS-family consoles running custom firmware.

It signs in to any Matrix homeserver with a username and password, lists your chats, and
sends and receives messages, including in encrypted rooms. It runs on old and New models.

| Chats | Conversation | Dark paper |
| --- | --- | --- |
| ![Chat list](docs/screenshots/chats.png) | ![Conversation](docs/screenshots/conversation.png) | ![Dark mode](docs/screenshots/conversation-dark.png) |

| Sign in | Device verification |
| --- | --- |
| ![Sign in](docs/screenshots/sign-in.png) | ![Emoji verification](docs/screenshots/verify.png) |

Screenshots are from the Azahar emulator with sample data.

## Status

Early, but usable for text chat.

Works:

- Password sign-in, with the session kept between runs
- Chat list with unread counts, invitations (accept or decline)
- Reading and sending text messages, loading older messages, typing notices, read markers
- End-to-end encryption (Olm and Megolm, using [vodozemac](https://github.com/matrix-org/vodozemac))
- Emoji (SAS) device verification
- Light and dark look, and the 3D slider: the dots sink behind the text

Not there yet:

- Key backup and key sharing between your own devices. Encrypted messages sent before the
  console signed in show as "unable to decrypt".
- Photos, files, reactions, replies and edits (shown as a line of text at most)
- Single sign-on (only password sign-in is supported)
- Device verification has only been tested against matrix-nio, not against Element

Security note: the app keeps your session and encryption keys unencrypted in
`sdmc:/3ds/matrix-chat-3ds/store.json`. Anyone with the SD card can read them.

## Installing

You need a console with custom firmware (Luma3DS) and the Homebrew Launcher.

- **Homebrew Launcher:** copy `matrix-chat-3ds.3dsx` to the `3ds` folder on the SD card.
- **HOME Menu:** install `matrix-chat-3ds.cia` with FBI.

On the sign-in screen, enter your homeserver (for example `matrix.org`, or a full address
such as `http://192.0.2.10:8008` for a server without HTTPS), your username and password.

Controls: tap a chat or press A to open it, Up/Down or the circle pad scroll, A writes a
message, B goes back, START quits.

## Building

Needs Docker on Linux (or WSL).

    docker build -t mx3ds-build tools      # once: devkitARM plus Rust nightly
    sh tools/build-core.sh                 # after changing core/
    sh build.sh                            # produces matrix-chat-3ds.3dsx
    sh tools/build-cia.sh                  # optional: matrix-chat-3ds.cia (see the script for the two tools it needs)

## How it is put together

- `core/` is a Rust library with all the Matrix logic and encryption. It does no I/O of
  its own: it hands the shell HTTP requests and is told the responses, so it is tested on
  a PC against a real homeserver. See [docs/core-api.md](docs/core-api.md) and
  [docs/core-testing.md](docs/core-testing.md).
- `source/` is the C++ shell: screens (citro2d), networking (libcurl and mbedTLS), files.
- `tools/` holds the build image, test helpers and emulator scripts. See
  [docs/testing.md](docs/testing.md).

## Credits and licence

Built with [devkitPro](https://devkitpro.org) (libctru, citro2d, citro3d),
[vodozemac](https://github.com/matrix-org/vodozemac), libcurl, mbedTLS and jansson.
`romfs/cacert.pem` is the Mozilla CA bundle as published by the curl project (MPL 2.0).

Licensed under the MIT License; see [LICENSE](LICENSE). The libraries it is built with keep
their own licences.

This is an independent hobby project. It is not affiliated with or endorsed by Nintendo or
The Matrix.org Foundation. "Matrix" is a trademark of The Matrix.org Foundation C.I.C.
