//! Stage 2: end-to-end encryption between core instances. Needs the test Synapse.
mod common;
use common::*;
use serde_json::{json, Value};

const MEGOLM: &str = "m.megolm.v1.aes-sha2";

/// Megolm session ids of this user's encrypted messages in the room, oldest first.
fn session_ids(token: &str, room_id: &str, sender: &str) -> Vec<String> {
    server_events(token, room_id)
        .iter()
        .filter(|e| e["type"] == "m.room.encrypted" && e["sender"] == sender)
        .map(|e| e["content"]["session_id"].as_str().unwrap().to_string())
        .collect()
}

fn send(c: &mut Client, room_id: &str, body: &str) {
    c.cmd(json!({ "cmd": "send_text", "room_id": room_id, "body": body }));
}

fn open(c: &mut Client, room_id: &str) {
    c.cmd(json!({ "cmd": "open_room", "room_id": room_id }));
    wait(&mut [c], "room to load", 20, |s| s[0]["open_room"]["loading_older"] == false);
}

#[test]
fn keys_are_published_and_accepted_by_the_server() {
    let ua = register("alice");
    let mut a = Client::login("alice", &ua.name);
    let device = a.device_id();
    wait_device_keys(&ua.token, &ua.id, &device);
    settle(&mut [&mut a], 500);
    let q = raw(&ua.token, "POST", "/_matrix/client/v3/keys/query", Some(json!({ "device_keys": { &ua.id: [] } })));
    let dk = &q["device_keys"][&ua.id][&device];
    assert_eq!(dk["algorithms"], json!(["m.olm.v1.curve25519-aes-sha2", MEGOLM]));
    let ed = dk["keys"][format!("ed25519:{device}")].as_str().unwrap();
    assert!(dk["keys"][format!("curve25519:{device}")].is_string());
    // Check the self-signature independently of the core's own code.
    let check = |obj: &Value| {
        let mut unsigned = obj.clone();
        let sig = unsigned["signatures"][&ua.id][format!("ed25519:{device}")].as_str().expect("signature present").to_string();
        unsigned.as_object_mut().unwrap().remove("signatures");
        unsigned.as_object_mut().unwrap().remove("unsigned");
        let key = vodozemac::Ed25519PublicKey::from_base64(ed).unwrap();
        key.verify(canonical(&unsigned).as_bytes(), &vodozemac::Ed25519Signature::from_base64(&sig).unwrap()).expect("signature verifies");
    };
    check(dk);
    // 50 one-time keys and a fallback key are on the server.
    let counts = raw(&a.token(), "POST", "/_matrix/client/v3/keys/upload", Some(json!({})));
    assert_eq!(counts["one_time_key_counts"]["signed_curve25519"], 50);
    let sync = raw(&a.token(), "GET", "/_matrix/client/v3/sync?timeout=0", None);
    assert_eq!(sync["device_unused_fallback_key_types"], json!(["signed_curve25519"]));
    // Claim one as another user would, and check its signature too.
    let ub = register("bob");
    let claimed = raw(&ub.token, "POST", "/_matrix/client/v3/keys/claim", Some(json!({ "one_time_keys": { &ua.id: { &device: "signed_curve25519" } } })));
    let (key_id, key) = claimed["one_time_keys"][&ua.id][&device].as_object().unwrap().iter().next().unwrap();
    assert!(key_id.starts_with("signed_curve25519:"));
    check(key);
    // Use up more than half: the core tops the pool back up to 50.
    for _ in 0..30 {
        raw(&ub.token, "POST", "/_matrix/client/v3/keys/claim", Some(json!({ "one_time_keys": { &ua.id: { &device: "signed_curve25519" } } })));
    }
    let token = a.token();
    wait(&mut [&mut a], "one-time keys topped up", 40, |_| {
        raw(&token, "POST", "/_matrix/client/v3/keys/upload", Some(json!({})))["one_time_key_counts"]["signed_curve25519"] == 50
    });
    // After a restart nothing is uploaded again (the keys are marked as published).
    a.restart();
    wait(&mut [&mut a], "ready", 20, |s| s[0]["state"] == "ready");
    settle(&mut [&mut a], 1500);
    assert!(!a.requests.iter().any(|r| r.contains("/keys/upload")), "{:?}", a.requests);
}

#[test]
fn encrypted_room_both_directions_restart_rotation_late_joiners() {
    let ua = register("alice");
    let ub = register("bob");
    let uc = register("carol");
    let mut a = Client::login("alice", &ua.name);
    let mut b = Client::login("bob", &ub.name);

    let room_id = create_room(&ua.token, Some("Secret"), &[&ub.id], Some(json!({ "algorithm": MEGOLM, "rotation_period_msgs": 4 })));
    let s = wait(&mut [&mut b], "invite", 20, |s| room(&s[0], &room_id).is_some());
    assert_eq!(room(&s[0], &room_id).unwrap()["encrypted"], true, "the invite already shows the room is encrypted");
    b.cmd(json!({ "cmd": "accept_invite", "room_id": room_id }));
    wait(&mut [&mut a, &mut b], "bob joined", 20, |s| {
        room(&s[1], &room_id).map(|r| r["invite"] == false).unwrap_or(false) && room(&s[0], &room_id).map(|r| r["last"].as_str().unwrap_or("").ends_with("joined")).unwrap_or(false)
    });
    assert_eq!(room(&a.snap(), &room_id).unwrap()["encrypted"], true);
    open(&mut a, &room_id);

    // Alice -> Bob. Bob has the room closed: the room list preview is decrypted too.
    send(&mut a, &room_id, "secret one");
    let s = wait(&mut [&mut a, &mut b], "first encrypted message", 30, |s| {
        has_msg(&s[0], "secret one", "text") && room(&s[1], &room_id).map(|r| r["last"] == format!("{}: secret one", ua.name)).unwrap_or(false)
    });
    assert_eq!(s[0]["open_room"]["encrypted"], true);
    // On the server it is ciphertext only.
    let events = server_events(&ua.token, &room_id);
    let last = events.last().unwrap();
    assert_eq!(last["type"], "m.room.encrypted");
    assert_eq!(last["content"]["algorithm"], MEGOLM);
    assert!(last["content"]["ciphertext"].is_string() && last["content"]["session_id"].is_string());
    assert!(!serde_json::to_string(&events).unwrap().contains("secret one"), "plaintext must never reach the server");
    assert!(!events.iter().any(|e| e["type"] == "m.room.message"));
    for want in ["/members", "/keys/query", "/keys/claim", "/sendToDevice/m.room.encrypted/"] {
        assert!(a.requests.iter().any(|r| r.contains(want)), "expected a {want} request");
    }

    // Bob -> Alice.
    open(&mut b, &room_id);
    assert!(has_msg(&b.snap(), "secret one", "text"), "history decrypts: {:?}", bodies(&b.snap()));
    send(&mut b, &room_id, "secret two");
    wait(&mut [&mut a, &mut b], "reply", 30, |s| has_msg(&s[0], "secret two", "text") && has_msg(&s[1], "secret two", "text"));

    // Restart Alice in the middle: old messages still decrypt, sending still works.
    a.restart();
    wait(&mut [&mut a], "ready after restart", 20, |s| s[0]["state"] == "ready");
    assert_eq!(room(&a.snap(), &room_id).unwrap()["encrypted"], true);
    open(&mut a, &room_id);
    let s = a.snap();
    assert!(has_msg(&s, "secret one", "text") && has_msg(&s, "secret two", "text"), "{:?}", bodies(&s));
    send(&mut a, &room_id, "after restart");
    wait(&mut [&mut a, &mut b], "message after restart", 30, |s| has_msg(&s[0], "after restart", "text") && has_msg(&s[1], "after restart", "text"));
    b.restart();
    wait(&mut [&mut b], "bob ready after restart", 20, |s| s[0]["state"] == "ready");
    open(&mut b, &room_id);
    send(&mut b, &room_id, "bob after restart");
    wait(&mut [&mut a, &mut b], "bob's message after restart", 30, |s| has_msg(&s[0], "bob after restart", "text") && has_msg(&s[1], "after restart", "text"));
    let ids = session_ids(&ua.token, &room_id, &ua.id);
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1], "the restart kept the outbound session");

    // Rotation after the room's message limit (4): the 5th message uses a new session.
    for i in 3..=5 {
        send(&mut a, &room_id, &format!("alice {i}"));
    }
    wait(&mut [&mut a, &mut b], "five messages", 30, |s| has_msg(&s[0], "alice 5", "text") && has_msg(&s[1], "alice 5", "text") && has_msg(&s[1], "alice 3", "text"));
    let ids = session_ids(&ua.token, &room_id, &ua.id);
    assert_eq!(ids.len(), 5);
    assert!(ids[0] == ids[3] && ids[3] != ids[4], "rotated after 4 messages: {ids:?}");

    // A member who joins later reads new messages but not old ones.
    let mut c = Client::login("carol", &uc.name);
    raw(&ua.token, "POST", &format!("/_matrix/client/v3/rooms/{}/invite", enc(&room_id)), Some(json!({ "user_id": uc.id })));
    wait(&mut [&mut c], "carol's invite", 20, |s| room(&s[0], &room_id).is_some());
    c.cmd(json!({ "cmd": "accept_invite", "room_id": room_id }));
    wait(&mut [&mut a, &mut b, &mut c], "carol joined", 20, |s| {
        room(&s[2], &room_id).map(|r| r["invite"] == false).unwrap_or(false) && bodies(&s[0]).iter().any(|b| b.starts_with("carol") && b.ends_with("joined"))
    });
    open(&mut c, &room_id);
    send(&mut a, &room_id, "hello carol");
    let s = wait(&mut [&mut a, &mut b, &mut c], "carol reads", 30, |s| has_msg(&s[2], "hello carol", "text") && has_msg(&s[1], "hello carol", "text"));
    let old: Vec<&Value> = s[2]["open_room"]["messages"].as_array().unwrap().iter().filter(|m| m["kind"] == "undecryptable").collect();
    assert!(old.len() >= 5, "older messages are undecryptable for carol: {:?}", bodies(&s[2]));
    assert!(old[0]["body"].as_str().unwrap().starts_with("Unable to decrypt"));
    assert!(!bodies(&s[2]).iter().any(|b| b.starts_with("secret")));
    send(&mut c, &room_id, "carol here");
    wait(&mut [&mut a, &mut b, &mut c], "carol's message", 30, |s| has_msg(&s[0], "carol here", "text") && has_msg(&s[1], "carol here", "text"));

    // Carol leaves: the next message uses a fresh session that she never gets.
    let before = session_ids(&ua.token, &room_id, &ua.id).last().unwrap().clone();
    let carol_keys_before = c.to_device_seen.len();
    raw(&uc.token, "POST", &format!("/_matrix/client/v3/rooms/{}/leave", enc(&room_id)), Some(json!({})));
    wait(&mut [&mut a, &mut b, &mut c], "carol left", 20, |s| bodies(&s[0]).iter().any(|b| b.starts_with("carol") && b.ends_with("left")) && room(&s[2], &room_id).is_none());
    send(&mut a, &room_id, "carol is gone");
    wait(&mut [&mut a, &mut b, &mut c], "message after leave", 30, |s| has_msg(&s[0], "carol is gone", "text") && has_msg(&s[1], "carol is gone", "text"));
    let after = session_ids(&ua.token, &room_id, &ua.id).last().unwrap().clone();
    assert_ne!(before, after, "rotated when a member left");
    settle(&mut [&mut c], 1000);
    assert_eq!(c.to_device_seen.len(), carol_keys_before, "carol got no key after leaving");

    // A device that signs in later (Bob's second device) reads new messages, from Alice
    // and from Bob's first device.
    let mut b2 = Client::login("bob2", &ub.name);
    wait_device_keys(&ua.token, &ub.id, &b2.device_id());
    settle(&mut [&mut a, &mut b, &mut b2], 1500);
    open(&mut b2, &room_id);
    send(&mut a, &room_id, "hello new device");
    wait(&mut [&mut a, &mut b, &mut b2], "new device reads alice", 30, |s| has_msg(&s[2], "hello new device", "text") && has_msg(&s[1], "hello new device", "text"));
    send(&mut b, &room_id, "from bob's first device");
    let s = wait(&mut [&mut a, &mut b, &mut b2], "new device reads bob", 30, |s| has_msg(&s[2], "from bob's first device", "text") && has_msg(&s[0], "from bob's first device", "text"));
    assert_eq!(msg(&s[2], "from bob's first device").unwrap()["mine"], true);
    send(&mut b2, &room_id, "from bob's second device");
    wait(&mut [&mut a, &mut b, &mut b2], "second device sends", 30, |s| has_msg(&s[0], "from bob's second device", "text") && has_msg(&s[1], "from bob's second device", "text"));

    // Bob's second device signs out: Alice must stop using the session it knew.
    let before = session_ids(&ua.token, &room_id, &ua.id).last().unwrap().clone();
    b2.cmd(json!({ "cmd": "logout" }));
    settle(&mut [&mut a, &mut b, &mut b2], 2000);
    send(&mut a, &room_id, "second device is gone");
    wait(&mut [&mut a, &mut b], "message after device removal", 30, |s| has_msg(&s[1], "second device is gone", "text"));
    let after = session_ids(&ua.token, &room_id, &ua.id).last().unwrap().clone();
    assert_ne!(before, after, "rotated when a device was removed");
    assert!(a.snap()["error"].is_null() && b.snap()["error"].is_null());
}

#[test]
fn undecryptable_until_the_key_arrives() {
    let ua = register("alice");
    let ub = register("bob");
    let mut a = Client::login("alice", &ua.name);
    let mut b = Client::login("bob", &ub.name);
    let room_id = create_room(&ua.token, Some("Late key"), &[&ub.id], Some(json!({ "algorithm": MEGOLM })));
    wait(&mut [&mut b], "invite", 20, |s| room(&s[0], &room_id).is_some());
    b.cmd(json!({ "cmd": "accept_invite", "room_id": room_id }));
    wait(&mut [&mut a, &mut b], "joined", 20, |s| room(&s[1], &room_id).map(|r| r["invite"] == false).unwrap_or(false));
    open(&mut a, &room_id);
    open(&mut b, &room_id);

    // The key message is held back (as if it were delayed); the room event arrives first.
    b.hold_to_device = true;
    send(&mut a, &room_id, "the key is late");
    let s = wait(&mut [&mut a, &mut b], "undecryptable message", 30, |s| {
        s[1]["open_room"]["messages"].as_array().unwrap().iter().any(|m| m["kind"] == "undecryptable")
    });
    let m = s[1]["open_room"]["messages"].as_array().unwrap().iter().find(|m| m["kind"] == "undecryptable").unwrap();
    assert_eq!(m["body"], "Unable to decrypt: waiting for the key");
    assert_eq!(m["sender"], ua.id.as_str());
    assert_eq!(room(&s[1], &room_id).unwrap()["last"], "Encrypted message");
    let id = m["id"].clone();

    // The key arrives: the same message turns readable, and so does the preview.
    b.hold_to_device = false;
    send(&mut a, &room_id, "nudge");
    let s = wait(&mut [&mut a, &mut b], "message readable", 40, |s| has_msg(&s[1], "the key is late", "text") && has_msg(&s[1], "nudge", "text"));
    assert_eq!(msg(&s[1], "the key is late").unwrap()["id"], id);
    assert!(!s[1]["open_room"]["messages"].as_array().unwrap().iter().any(|m| m["kind"] == "undecryptable"));
    assert_eq!(room(&s[1], &room_id).unwrap()["last"], format!("{}: nudge", ua.name));

    // Same thing with the room closed: only the preview is waiting for the key.
    b.cmd(json!({ "cmd": "close_room" }));
    assert!(b.snap()["open_room"].is_null());
    let room2 = create_room(&ua.token, Some("Late key 2"), &[&ub.id], Some(json!({ "algorithm": MEGOLM })));
    wait(&mut [&mut b], "invite", 20, |s| room(&s[0], &room2).is_some());
    b.cmd(json!({ "cmd": "accept_invite", "room_id": room2 }));
    wait(&mut [&mut a, &mut b], "joined", 20, |s| room(&s[1], &room2).map(|r| r["invite"] == false).unwrap_or(false));
    b.hold_to_device = true;
    send(&mut a, &room2, "preview later");
    wait(&mut [&mut a, &mut b], "encrypted preview", 30, |s| room(&s[1], &room2).unwrap()["last"] == "Encrypted message");
    b.hold_to_device = false;
    send(&mut a, &room_id, "nudge 2");
    wait(&mut [&mut a, &mut b], "preview readable", 40, |s| room(&s[1], &room2).unwrap()["last"] == format!("{}: preview later", ua.name));
}
