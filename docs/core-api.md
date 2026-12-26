# Interface between the app and the Matrix core

The app is two parts:

- **The core** (`core/`, Rust, static library `libmxcore.a`): all Matrix logic and
  encryption. It never touches the network, the clock, files or threads.
- **The shell** (`source/`, C++): screens, input, HTTP (libcurl), files, threads.

The core is "sans-IO": it hands the shell HTTP requests to perform and is told the
responses. This lets the same core run on a PC for automated tests against a real
homeserver, and keeps everything 3DS-specific out of it.

## C functions (`include/mxcore.h`)

```c
typedef struct MxCore MxCore;

MxCore*  mx_new(const char* store_json);          // store_json may be NULL (first run)
void     mx_free(MxCore*);

void     mx_command(MxCore*, const char* json, uint64_t now_ms);

char*    mx_poll_request(MxCore*, int lane, uint64_t now_ms);   // NULL = nothing to do now
void     mx_on_response(MxCore*, uint32_t id, int status,
                        const uint8_t* body, size_t len, uint64_t now_ms);

uint32_t mx_generation(MxCore*);                  // changes whenever the snapshot would
char*    mx_snapshot(MxCore*);                    // JSON, see below
char*    mx_take_store(MxCore*);                  // JSON to save, or NULL if unchanged
void     mx_string_free(char*);                   // frees any char* returned above
```

Rules:

- Not thread-safe. The shell holds one lock around every call.
- `now_ms` is Unix time in milliseconds, supplied by the shell.
- Every returned `char*` is UTF-8, NUL-terminated, freed with `mx_string_free`.
- The core must never panic across the boundary; errors surface in the snapshot.

## Requests

`mx_poll_request` returns one request for the given lane, or NULL.

- **Lane 0** carries only the long-polling `/sync`.
- **Lane 1** carries everything else, one request at a time, in the order the core wants.

A lane has at most one request outstanding: after returning a request the core returns
NULL for that lane until `mx_on_response` arrives for its id.

```json
{"id": 7, "method": "POST", "url": "https://example.org/_matrix/client/v3/login",
 "token": "syt_...", "body": "{...}", "timeout_ms": 40000}
```

`token` (Bearer access token) and `body` may be null. The shell sends
`Content-Type: application/json` when there is a body.

`mx_on_response`: `status` is the HTTP status, or `0` when the request failed before
getting one (no network, TLS failure, timeout); then `body` holds a short error text.
The core decides about retries and backoff (by returning the request again later).

## Commands (`mx_command`)

```json
{"cmd": "login", "homeserver": "example.org", "user": "alice", "password": "...",
 "device_name": "Matrix Chat 3DS"}
{"cmd": "logout"}
{"cmd": "open_room", "room_id": "!abc:example.org"}
{"cmd": "close_room"}
{"cmd": "send_text", "room_id": "!abc:example.org", "body": "hello"}
{"cmd": "load_older", "room_id": "!abc:example.org"}
{"cmd": "mark_read", "room_id": "!abc:example.org"}
{"cmd": "accept_invite", "room_id": "!abc:example.org"}
{"cmd": "decline_invite", "room_id": "!abc:example.org"}
{"cmd": "verify_start"}
{"cmd": "verify_accept"}
{"cmd": "verify_confirm"}
{"cmd": "verify_cancel"}
{"cmd": "clear_error"}
```

`homeserver` accepts a bare name (`example.org`), a name with port (`chat.example.org:8448`)
or a full URL (`http://192.0.2.10:8008`). For a bare name the core tries
`https://NAME/.well-known/matrix/client` first and falls back to `https://NAME`.
An explicit `http://` URL is allowed (LAN test servers).

## Snapshot (`mx_snapshot`)

```json
{
  "state": "logged_out | logging_in | syncing | ready",
  "error": null,
  "user_id": "@alice:example.org", "device_id": "ABCDEFGH", "homeserver": "https://example.org",
  "verified": false,
  "rooms": [
    {"id": "!abc:example.org", "name": "Family", "last": "Bob: dinner at 7?",
     "last_ts": 1766700000000, "unread": 2, "encrypted": true, "invite": false,
     "inviter": null}
  ],
  "open_room": {
    "id": "!abc:example.org", "name": "Family", "encrypted": true,
    "can_load_older": true, "loading_older": false,
    "typing": ["Bob"],
    "messages": [
      {"id": "$event_or_local_id", "sender": "@bob:example.org", "sender_name": "Bob",
       "mine": false, "ts": 1766700000000,
       "kind": "text | emote | notice | image | file | state | undecryptable",
       "body": "dinner at 7?", "status": "sent | sending | failed"}
    ]
  },
  "verification": {
    "phase": "incoming_request | waiting | show_emoji | done | cancelled",
    "other": "Bob's phone",
    "emoji": [{"symbol": "\ud83d\udc36", "name": "Dog"}]
  }
}
```

- `state`: `syncing` means logged in but the first sync has not finished; `ready` after it.
- `error`: a short sentence a person can act on, or null. It stays until `clear_error`,
  a successful retry, or the next command.
- `rooms`: invites first, then by `last_ts` descending.
- `open_room` is null when no room is open. `messages` is oldest first and capped (about
  200); non-text events get a readable `body` (`"sent a photo"`, `"Bob joined"`).
- `verification` is null unless a device verification is in progress.

## Store

`mx_take_store` returns the whole persistent state (session, sync position, encryption
keys, room summaries) as one JSON document when it has changed since the last call. The
shell writes it to `sdmc:/3ds/matrix-chat-3ds/store.json` (write to a temp file, then
rename) and passes it back to `mx_new` on the next start. It holds the access token and
private keys, so it is never logged.
