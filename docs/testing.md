# Testing the app

## A test homeserver

Use a throwaway Synapse with two accounts, `tester` (for the console) and `friend`. Copy
`test-accounts.example.json` to `test-accounts.local.json` (not committed) and fill in the
server address and the two passwords.

- `python tools/seed-test-server.py` makes a plain and an encrypted room and invites `tester`.
- `sh tools/friend-bot.sh` runs `friend` as an independent encrypted client (matrix-nio)
  that joins rooms and answers every message, saying whether it arrived encrypted.

## In the emulator

`sh tools/emu-run.sh OUT.png 'AUTOLOGIN-JSON' [seconds]` (Git Bash on Windows, with
`AZAHAR_DIR` set to a portable Azahar folder) runs the package in Azahar and saves a
picture of both screens. The emulator cannot be typed into from a script, so the app reads
`sdmc:/3ds/matrix-chat-3ds/autologin.json` if it exists:

    {"homeserver": "...", "user": "...", "password": "...",
     "accept_invites": true, "open": "part of a room name", "send": "text to send",
     "open_first": true, "menu": true, "verify": true}

It signs in (if not already signed in) and performs the listed actions. Never put a real
account's password in that file.

`sh build.sh FAKE=1` (after deleting `build/*.o`) builds with sample data and no server;
the screenshots in the README were made this way.

## On a console

Copy `matrix-chat-3ds.3dsx` to the `3ds` folder of the SD card and start it from the
Homebrew Launcher. The app keeps its files in `sdmc:/3ds/matrix-chat-3ds/`:
`store.json` (session and encryption keys: private), `config.json`, `log.txt`.
