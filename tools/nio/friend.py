"""A chat partner for testing on a real homeserver: signs in as the "friend" test account
with matrix-nio (an independent, encrypted Matrix client), joins rooms it is invited to
and answers every message with what it received and whether it arrived encrypted.

Reads /accounts.json (the untracked test-accounts.local.json). Keeps its encryption keys
in /store so it stays the same device between runs.
"""
import asyncio
import json
import os

from nio import (AsyncClient, AsyncClientConfig, InviteMemberEvent, LoginResponse, MegolmEvent,
                 RoomMessageText)

cfg = json.load(open("/accounts.json"))
HS = cfg["homeserver"]
ACCOUNT = next(a for a in cfg["accounts"] if a["user"] == "friend")
SESSION = "/store/session.json"


def log(*parts):
    print(*parts, flush=True)


async def main():
    os.makedirs("/store", exist_ok=True)
    config = AsyncClientConfig(encryption_enabled=True, store_sync_tokens=True)
    if os.path.exists(SESSION):
        s = json.load(open(SESSION))
        client = AsyncClient(HS, s["user_id"], device_id=s["device_id"], store_path="/store", config=config)
        client.restore_login(s["user_id"], s["device_id"], s["access_token"])
    else:
        client = AsyncClient(HS, ACCOUNT["user"], store_path="/store", config=config)
        resp = await client.login(ACCOUNT["password"], device_name="Friend bot (nio)")
        if not isinstance(resp, LoginResponse):
            raise SystemExit(f"login failed: {resp}")
        json.dump({"user_id": resp.user_id, "device_id": resp.device_id, "access_token": resp.access_token},
                  open(SESSION, "w"))
    log("friend ready as", client.user_id, client.device_id)
    started = asyncio.get_event_loop().time()

    async def send(room_id, body):
        await client.joined_members(room_id)
        if client.should_query_keys:
            await client.keys_query()
        resp = await client.room_send(room_id, "m.room.message", {"msgtype": "m.text", "body": body},
                                      ignore_unverified_devices=True)
        log("sent", repr(body), type(resp).__name__)

    async def on_invite(room, event):
        if event.state_key == client.user_id and event.membership == "invite":
            log("joining", room.room_id, type(await client.join(room.room_id)).__name__)

    async def on_text(room, event):
        if event.sender == client.user_id or asyncio.get_event_loop().time() - started < 3:
            return  # skip own messages and the backlog replayed at start
        how = "encrypted" if event.decrypted else "not encrypted"
        log("got", repr(event.body), how, "from", event.sender)
        await send(room.room_id, f"Friend got \"{event.body}\" ({how})")

    async def on_undecrypted(room, event):
        if asyncio.get_event_loop().time() - started < 3:
            return
        log("could NOT decrypt", event.event_id)
        await send(room.room_id, "Friend could not decrypt your last message")

    client.add_event_callback(on_invite, InviteMemberEvent)
    client.add_event_callback(on_text, RoomMessageText)
    client.add_event_callback(on_undecrypted, MegolmEvent)
    await client.sync_forever(timeout=5000, full_state=True)


asyncio.run(main())
