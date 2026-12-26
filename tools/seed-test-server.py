"""Seeds the LAN test homeserver with rooms and a few messages.

Reads test-accounts.local.json (untracked; holds the test server address and two test
accounts). Creates, as "friend": a plain room and an encrypted room, both inviting
"tester", and posts a few plain messages in the plain room. Safe to run again: it makes
new rooms each time, so pass --say "text" to only post a message in the newest plain room.
"""
import json, sys, urllib.request, pathlib, time

cfg = json.loads((pathlib.Path(__file__).parent.parent / "test-accounts.local.json").read_text())
HS = cfg["homeserver"]
ACC = {a["user"]: a["password"] for a in cfg["accounts"]}

def call(method, path, token=None, body=None):
    req = urllib.request.Request(HS + path, method=method,
                                 data=json.dumps(body).encode() if body is not None else None)
    req.add_header("Content-Type", "application/json")
    if token:
        req.add_header("Authorization", "Bearer " + token)
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())

def login(user):
    r = call("POST", "/_matrix/client/v3/login", body={
        "type": "m.login.password", "identifier": {"type": "m.id.user", "user": user},
        "password": ACC[user], "initial_device_display_name": "seed script"})
    return r["access_token"], r["user_id"]

def say(token, room, text):
    call("PUT", f"/_matrix/client/v3/rooms/{room}/send/m.room.message/{time.time_ns()}", token,
         {"msgtype": "m.text", "body": text})

friend, friend_id = login("friend")
tester_id = "@tester:" + friend_id.split(":", 1)[1]

if "--say" in sys.argv:
    text = sys.argv[sys.argv.index("--say") + 1]
    rooms = call("GET", "/_matrix/client/v3/joined_rooms", friend)["joined_rooms"]
    for room in rooms:
        state = call("GET", f"/_matrix/client/v3/rooms/{room}/state", friend)
        types = {e["type"] for e in state}
        if "m.room.encryption" not in types:
            say(friend, room, text)
            print("posted in", room)
            break
    sys.exit(0)

call("PUT", f"/_matrix/client/v3/profile/{friend_id}/displayname", friend, {"displayname": "Friend"})
plain = call("POST", "/_matrix/client/v3/createRoom", friend,
             {"name": "Plain test room", "invite": [tester_id], "preset": "private_chat"})["room_id"]
for text in ["Hello from the test server.", "This room is not encrypted.",
             "A longer message to check that text wraps properly across several lines on the top screen of the console."]:
    say(friend, plain, text)
secret = call("POST", "/_matrix/client/v3/createRoom", friend,
              {"name": "Encrypted test room", "invite": [tester_id], "preset": "private_chat",
               "initial_state": [{"type": "m.room.encryption", "state_key": "",
                                  "content": {"algorithm": "m.megolm.v1.aes-sha2"}}]})["room_id"]
print("plain room", plain)
print("encrypted room", secret)
