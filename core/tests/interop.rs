//! Interoperability with an independent implementation: matrix-nio (Python, libolm),
//! running in the mxtest-nio container (tools/nio/bot.py). Needs tools/test-core.sh.
mod common;
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const MEGOLM: &str = "m.megolm.v1.aes-sha2";

fn bot() -> String {
    std::env::var("MXTEST_BOT").expect("MXTEST_BOT not set (run tools/test-core.sh)")
}

fn wait_joined(token: &str, room_id: &str, user: &str) {
    let start = Instant::now();
    loop {
        let v = raw(token, "GET", &format!("/_matrix/client/v3/rooms/{}/joined_members", enc(room_id)), None);
        if v["joined"][user].is_object() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "{user} never joined");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn nio_and_the_core_read_each_other() {
    let bot = bot();
    let ua = register("alice");
    let mut a = Client::login("alice", &ua.name);
    wait_device_keys(&ua.token, &ua.id, &a.device_id());

    // Room 1: nio speaks first. It has to fetch the core's device keys, check their
    // signature, claim one of the core's one-time keys and start the Olm session itself.
    let room1 = create_room(&ua.token, Some("hello nio"), &[&bot], Some(json!({ "algorithm": MEGOLM })));
    wait(&mut [&mut a], "the new room", 20, |s| room(&s[0], &room1).is_some());
    a.cmd(json!({ "cmd": "open_room", "room_id": room1 }));
    let s = wait(&mut [&mut a], "nio's encrypted greeting", 60, |s| has_msg(&s[0], "hello from nio", "text"));
    assert_eq!(msg(&s[0], "hello from nio").unwrap()["sender"], bot.as_str());
    let events = server_events(&ua.token, &room1);
    assert!(events.iter().any(|e| e["type"] == "m.room.encrypted" && e["sender"] == bot.as_str()), "nio's message was encrypted");
    assert!(!serde_json::to_string(&events).unwrap().contains("hello from nio"));
    assert!(a.to_device_seen.iter().any(|e| e["type"] == "m.room.encrypted" && e["sender"] == bot.as_str()
        && e["content"]["ciphertext"].as_object().unwrap().values().any(|c| c["type"] == 0)), "nio opened the Olm session with a pre-key message");
    assert!(!a.requests.iter().any(|r| r.contains("/keys/claim")));

    // The core answers in that room (over the Olm session nio started) and nio decrypts it.
    a.cmd(json!({ "cmd": "send_text", "room_id": room1, "body": "ping one" }));
    wait(&mut [&mut a], "nio's answer", 60, |s| has_msg(&s[0], "pong one (was encrypted)", "text"));
    assert!(!a.requests.iter().any(|r| r.contains("/keys/claim")), "reused nio's Olm session");

    // Room 2: the core speaks first, after a restart. It has to check nio's device keys,
    // claim a one-time key from nio and start the Olm session itself.
    a.restart();
    wait(&mut [&mut a], "ready after restart", 20, |s| s[0]["state"] == "ready");
    let ub = register("bob");
    let mut b = Client::login("bob", &ub.name);
    let room2 = create_room(&ub.token, Some("quiet room"), &[&bot], Some(json!({ "algorithm": MEGOLM })));
    wait_joined(&ub.token, &room2, &bot);
    wait(&mut [&mut b], "the new room", 20, |s| room(&s[0], &room2).is_some());
    settle(&mut [&mut b], 500);
    b.cmd(json!({ "cmd": "open_room", "room_id": room2 }));
    b.cmd(json!({ "cmd": "send_text", "room_id": room2, "body": "ping two" }));
    let s = wait(&mut [&mut b], "nio's answer to the core's first message", 60, |s| has_msg(&s[0], "pong two (was encrypted)", "text"));
    assert!(b.requests.iter().any(|r| r.contains("/keys/claim")), "the core claimed nio's one-time key");
    assert!(!bodies(&s[0]).iter().any(|m| m.contains("could not decrypt")), "{:?}", bodies(&s[0]));
    let events = server_events(&ub.token, &room2);
    assert!(!events.iter().any(|e| e["type"] == "m.room.message"), "nothing was sent in the clear");

    // Three-way: alice (core), bob (core) and nio in one room; a few rounds each way.
    raw(&ub.token, "POST", &format!("/_matrix/client/v3/rooms/{}/invite", enc(&room2)), Some(json!({ "user_id": ua.id })));
    wait(&mut [&mut a], "alice's invite", 20, |s| room(&s[0], &room2).is_some());
    a.cmd(json!({ "cmd": "accept_invite", "room_id": room2 }));
    wait(&mut [&mut a, &mut b], "alice joined", 20, |s| room(&s[0], &room2).map(|r| r["invite"] == false).unwrap_or(false));
    a.cmd(json!({ "cmd": "open_room", "room_id": room2 }));
    settle(&mut [&mut a, &mut b], 1500);
    for i in 3..=5 {
        let who = if i % 2 == 0 { &mut b } else { &mut a };
        who.cmd(json!({ "cmd": "send_text", "room_id": room2, "body": format!("ping {i}") }));
        let want = format!("pong {i} (was encrypted)");
        wait(&mut [&mut a, &mut b], "three-way round", 60, |s| has_msg(&s[0], &want, "text") && has_msg(&s[1], &want, "text"));
    }
    let all: Vec<Value> = [a.snap(), b.snap()].to_vec();
    for s in &all {
        assert!(!bodies(s).iter().any(|m| m.contains("could not decrypt")), "{:?}", bodies(s));
        assert!(s["error"].is_null());
    }
}

/// Emoji verification against matrix-nio's implementation: nio (another device of the
/// same account) starts, the core accepts, both must compute the same emoji and accept
/// each other's proof.
#[test]
fn emoji_verification_with_nio() {
    let name = std::env::var("MXTEST_SAS_USER").expect("MXTEST_SAS_USER not set (run tools/test-core.sh)");
    let mut a = Client::login("core", &name);
    let s = wait(&mut [&mut a], "nio to start a verification", 60, |s| s[0]["verification"]["phase"] == "incoming_request");
    assert_eq!(s[0]["verification"]["other"], "nio sas");
    a.cmd(json!({ "cmd": "verify_accept" }));
    let s = wait(&mut [&mut a], "emoji", 60, |s| s[0]["verification"]["phase"] == "show_emoji");
    let ours: Vec<String> = s[0]["verification"]["emoji"].as_array().unwrap().iter().map(|e| e["symbol"].as_str().unwrap().to_string()).collect();
    let start = Instant::now();
    let theirs = loop {
        a.pump();
        if let Some(e) = a.to_device_seen.iter().find(|e| e["type"] == "mxtest.sas" && e["content"]["emoji"].is_array()) {
            break e["content"]["emoji"].clone();
        }
        assert!(start.elapsed() < Duration::from_secs(30), "nio never reported its emoji");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(json!(ours), theirs, "the core and nio show the same emoji");
    a.cmd(json!({ "cmd": "verify_confirm" }));
    let s = wait(&mut [&mut a], "verification to finish", 60, |s| s[0]["verification"]["phase"] != "waiting" && s[0]["verification"]["phase"] != "show_emoji");
    assert_eq!(s[0]["verification"]["phase"], "done", "{}", s[0]["verification"]);
    let start = Instant::now();
    loop {
        a.pump();
        assert!(!a.to_device_seen.iter().any(|e| e["type"] == "mxtest.sas" && !e["content"]["cancelled"].is_null()), "nio cancelled");
        if a.to_device_seen.iter().any(|e| e["type"] == "mxtest.sas" && e["content"]["verified"] == true) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "nio never confirmed the core's proof");
        std::thread::sleep(Duration::from_millis(20));
    }
}
