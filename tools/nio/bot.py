"""Interoperability partner for the core's tests: a small matrix-nio (libolm) program.

It runs two independent clients:

* the "bot" (user MXTEST_BOT): joins every room it is invited to, says "hello from nio"
  in encrypted rooms whose name starts with "hello", and answers "ping X" with
  "pong X (was encrypted|was plain)". If it cannot decrypt something it says so.
* the "sas" client (user MXTEST_SAS_USER, optional): waits for another device of its own
  account to appear, starts an emoji verification with it, and tells that device (in a
  custom to-device message "mxtest.sas") which emoji it sees and whether it succeeded.
"""
import asyncio
import hashlib
import hmac
import json
import os
import urllib.request

from nio import (AsyncClient, AsyncClientConfig, InviteMemberEvent, KeyVerificationCancel,
                 KeyVerificationKey, KeyVerificationMac, KeyVerificationStart, MegolmEvent,
                 RoomMessageText, SyncResponse, ToDeviceMessage)

HS = os.environ["MXTEST_HS"]
SECRET = os.environ["MXTEST_SECRET"]
SERVER_NAME = "mxtest.localhost"
PASSWORD = "mxtest-password"


def log(*parts):
    print(*parts, flush=True)


def register(user):
    nonce = json.load(urllib.request.urlopen(HS + "/_synapse/admin/v1/register"))["nonce"]
    mac = hmac.new(SECRET.encode(), digestmod=hashlib.sha1)
    mac.update(nonce.encode() + b"\x00" + user.encode() + b"\x00" + PASSWORD.encode() + b"\x00notadmin")
    body = json.dumps({"nonce": nonce, "username": user, "password": PASSWORD, "admin": False,
                       "mac": mac.hexdigest()}).encode()
    req = urllib.request.Request(HS + "/_synapse/admin/v1/register", data=body,
                                 headers={"Content-Type": "application/json"})
    urllib.request.urlopen(req).read()


async def make_client(user, name):
    register(user)
    path = "/tmp/" + user
    os.makedirs(path, exist_ok=True)
    client = AsyncClient(HS, f"@{user}:{SERVER_NAME}", store_path=path,
                         config=AsyncClientConfig(encryption_enabled=True))
    resp = await client.login(PASSWORD, device_name=name)
    log(name, "logged in:", resp)
    return client


async def run_bot(user):
    client = await make_client(user, "nio bot")
    greeted = set()

    async def send(room_id, body):
        await client.joined_members(room_id)
        if client.should_query_keys:
            await client.keys_query()
        resp = await client.room_send(room_id, "m.room.message", {"msgtype": "m.text", "body": body},
                                      ignore_unverified_devices=True)
        log("bot sent", repr(body), type(resp).__name__)

    async def on_invite(room, event):
        if event.state_key == client.user_id and event.membership == "invite":
            log("bot joins", room.room_id, type(await client.join(room.room_id)).__name__)

    async def on_text(room, event):
        if event.sender == client.user_id:
            return
        how = "was encrypted" if event.decrypted else "was plain"
        log("bot got", repr(event.body), how, "from", event.sender)
        if event.body.startswith("ping "):
            await send(room.room_id, f"pong {event.body[5:]} ({how})")

    async def on_undecrypted(room, event):
        log("bot could NOT decrypt", event.event_id, "session", event.session_id)
        await send(room.room_id, "nio could not decrypt " + event.event_id)

    async def on_sync(_resp):
        for room_id, room in list(client.rooms.items()):
            if room_id in greeted or not room.encrypted or not (room.name or "").startswith("hello"):
                continue
            greeted.add(room_id)
            await send(room_id, "hello from nio")

    client.add_event_callback(on_invite, InviteMemberEvent)
    client.add_event_callback(on_text, RoomMessageText)
    client.add_event_callback(on_undecrypted, MegolmEvent)
    client.add_response_callback(on_sync, SyncResponse)
    await client.sync_forever(timeout=2000, full_state=True)


async def run_sas(user):
    client = await make_client(user, "nio sas")
    started = set()

    async def tell(device_id, content):
        await client.to_device(ToDeviceMessage("mxtest.sas", client.user_id, device_id, content))

    async def on_event(event):
        log("sas event", type(event).__name__, event.source.get("content"))
        sas = client.key_verifications.get(event.transaction_id)
        if isinstance(event, KeyVerificationCancel):
            log("sas CANCELLED", event.code, event.reason)
            for device_id in started:
                await tell(device_id, {"cancelled": event.code})
            return
        if sas is None:
            return
        if isinstance(event, KeyVerificationKey):
            emoji = [symbol for symbol, _name in sas.get_emoji()]
            log("sas emoji", emoji)
            await tell(sas.other_olm_device.id, {"emoji": emoji})
            await client.confirm_short_auth_string(event.transaction_id)
        elif isinstance(event, KeyVerificationMac):
            log("sas verified:", sas.verified, "state", sas.state)
            await tell(sas.other_olm_device.id, {"verified": bool(sas.verified)})

    client.add_to_device_callback(on_event, (KeyVerificationStart, KeyVerificationKey, KeyVerificationMac,
                                             KeyVerificationCancel))

    async def on_sync(_resp):
        for device in client.device_store.active_user_devices(client.user_id):
            if device.id == client.device_id or device.id in started:
                continue
            started.add(device.id)
            log("sas starts verification with", device.id, type(await client.start_key_verification(device)).__name__)

    client.add_response_callback(on_sync, SyncResponse)

    async def watch_own_devices():
        # nio only tracks users it shares an encrypted room with; ask for our own devices.
        while not started:
            client.olm.users_for_key_query.add(client.user_id)
            await asyncio.sleep(1)

    await asyncio.gather(client.sync_forever(timeout=2000, full_state=True), watch_own_devices())


async def main():
    tasks = [run_bot(os.environ["MXTEST_BOT"])]
    if os.environ.get("MXTEST_SAS_USER"):
        tasks.append(run_sas(os.environ["MXTEST_SAS_USER"]))
    await asyncio.gather(*tasks)


asyncio.run(main())
