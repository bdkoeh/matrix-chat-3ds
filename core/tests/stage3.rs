//! Stage 3: emoji (SAS) verification between two devices of one account, and what the
//! core reports about cross-signing. Needs the test Synapse.
mod common;
use common::*;
use serde_json::{json, Value};
use vodozemac::Ed25519SecretKey;

fn sign(key: &Ed25519SecretKey, obj: &Value) -> String {
    let mut copy = obj.clone();
    copy.as_object_mut().unwrap().remove("signatures");
    copy.as_object_mut().unwrap().remove("unsigned");
    key.sign(canonical(&copy).as_bytes()).to_base64()
}

/// Cross-signing keys held by the test, standing in for the user's main client.
struct CrossSigning {
    master_pub: String,
    ssk: Ed25519SecretKey,
    ssk_pub: String,
}

fn set_up_cross_signing(user: &User) -> CrossSigning {
    let master = Ed25519SecretKey::new();
    let ssk = Ed25519SecretKey::new();
    let usk = Ed25519SecretKey::new();
    let pubkey = |k: &Ed25519SecretKey| k.public_key().to_base64();
    let make = |k: &Ed25519SecretKey, usage: &str| {
        let mut obj = json!({ "user_id": user.id, "usage": [usage], "keys": { format!("ed25519:{}", pubkey(k)): pubkey(k) } });
        if usage != "master" {
            obj["signatures"] = json!({ &user.id: { format!("ed25519:{}", pubkey(&master)): sign(&master, &obj) } });
        }
        obj
    };
    let mut body = json!({ "master_key": make(&master, "master"), "self_signing_key": make(&ssk, "self_signing"), "user_signing_key": make(&usk, "user_signing") });
    let (status, v) = raw_status(&user.token, "POST", "/_matrix/client/v3/keys/device_signing/upload", Some(body.clone()));
    if status == 401 {
        body["auth"] = json!({ "type": "m.login.password", "identifier": { "type": "m.id.user", "user": user.id }, "password": PASSWORD, "session": v["session"] });
        raw(&user.token, "POST", "/_matrix/client/v3/keys/device_signing/upload", Some(body));
    } else {
        assert_eq!(status, 200, "{v}");
    }
    CrossSigning { master_pub: pubkey(&master), ssk_pub: pubkey(&ssk), ssk }
}

/// Signs a device with the self-signing key, as the user's main client does after a
/// successful verification.
fn cross_sign_device(user: &User, xs: &CrossSigning, device: &str) {
    let q = raw(&user.token, "POST", "/_matrix/client/v3/keys/query", Some(json!({ "device_keys": { &user.id: [] } })));
    let mut obj = q["device_keys"][&user.id][device].clone();
    assert!(obj.is_object(), "device {device} has keys");
    let sig = sign(&xs.ssk, &obj);
    obj.as_object_mut().unwrap().remove("unsigned");
    obj["signatures"] = json!({ &user.id: { format!("ed25519:{}", xs.ssk_pub): sig } });
    let v = raw(&user.token, "POST", "/_matrix/client/v3/keys/signatures/upload", Some(json!({ &user.id: { device: obj } })));
    assert!(v["failures"].as_object().map(|f| f.is_empty()).unwrap_or(true), "{v}");
}

fn phase(s: &Value) -> &str {
    s["verification"]["phase"].as_str().unwrap_or("none")
}

/// Starts a verification from `from`; retries until it knows another device exists.
fn start(from: &mut Client, other: &mut Client) {
    for _ in 0..60 {
        from.cmd(json!({ "cmd": "verify_start" }));
        if !from.snap()["verification"].is_null() {
            return;
        }
        assert_eq!(from.snap()["error"], "No other signed-in device was found to verify with.");
        settle(&mut [&mut *from, &mut *other], 250);
    }
    panic!("never learned about the other device");
}

/// Runs a whole emoji verification and returns the emoji both sides showed.
fn verify(starter: &mut Client, accepter: &mut Client) -> Value {
    start(starter, accepter);
    assert_eq!(phase(&starter.snap()), "waiting");
    let s = wait(&mut [&mut *starter, &mut *accepter], "incoming request", 30, |s| phase(&s[1]) == "incoming_request");
    assert_eq!(s[1]["verification"]["other"], format!("{} (core test)", starter.label));
    accepter.cmd(json!({ "cmd": "verify_accept" }));
    let s = wait(&mut [&mut *starter, &mut *accepter], "emoji on both", 30, |s| phase(&s[0]) == "show_emoji" && phase(&s[1]) == "show_emoji");
    let emoji = s[0]["verification"]["emoji"].clone();
    assert_eq!(emoji.as_array().unwrap().len(), 7);
    assert_eq!(emoji, s[1]["verification"]["emoji"], "both devices show the same emoji");
    assert!(emoji[0]["symbol"].is_string() && emoji[0]["name"].is_string());
    assert_eq!(s[0]["verification"]["other"], format!("{} (core test)", accepter.label));
    starter.cmd(json!({ "cmd": "verify_confirm" }));
    let s = wait(&mut [&mut *starter, &mut *accepter], "one side confirmed", 30, |s| phase(&s[0]) == "waiting");
    assert_eq!(phase(&s[1]), "show_emoji");
    accepter.cmd(json!({ "cmd": "verify_confirm" }));
    wait(&mut [&mut *starter, &mut *accepter], "both done", 30, |s| phase(&s[0]) == "done" && phase(&s[1]) == "done");
    // Dismiss the result.
    starter.cmd(json!({ "cmd": "verify_confirm" }));
    accepter.cmd(json!({ "cmd": "verify_cancel" }));
    assert!(starter.snap()["verification"].is_null() && accepter.snap()["verification"].is_null());
    emoji
}

#[test]
fn emoji_verification_between_two_devices() {
    let user = register("alice");
    let mut a1 = Client::login("phone", &user.name);
    let mut a2 = Client::login("console", &user.name);
    let first = verify(&mut a1, &mut a2);
    assert_eq!(a1.snap()["verified"], false, "no cross-signing on this account yet");

    // The other direction gives different emoji (fresh keys every time).
    let second = verify(&mut a2, &mut a1);
    assert_ne!(first, second);

    // Declining: the other side is told.
    start(&mut a1, &mut a2);
    wait(&mut [&mut a1, &mut a2], "incoming request", 30, |s| phase(&s[1]) == "incoming_request");
    a2.cmd(json!({ "cmd": "verify_cancel" }));
    assert!(a2.snap()["verification"].is_null());
    let s = wait(&mut [&mut a1, &mut a2], "cancel reaches the starter", 30, |s| phase(&s[0]) == "cancelled");
    assert_eq!(s[0]["verification"]["reason"], "The other device cancelled.");
    a1.cmd(json!({ "cmd": "verify_cancel" }));
    assert!(a1.snap()["verification"].is_null());

    // "They don't match": cancelling while the emoji are shown stops both sides.
    start(&mut a2, &mut a1);
    wait(&mut [&mut a1, &mut a2], "incoming request", 30, |s| phase(&s[0]) == "incoming_request");
    a1.cmd(json!({ "cmd": "verify_accept" }));
    wait(&mut [&mut a1, &mut a2], "emoji", 30, |s| phase(&s[0]) == "show_emoji" && phase(&s[1]) == "show_emoji");
    a2.cmd(json!({ "cmd": "verify_confirm" }));
    a1.cmd(json!({ "cmd": "verify_cancel" }));
    let s = wait(&mut [&mut a1, &mut a2], "mismatch reaches the other side", 30, |s| phase(&s[1]) == "cancelled");
    assert_eq!(s[1]["verification"]["reason"], "The other device says the emoji did not match.");
    a2.cmd(json!({ "cmd": "verify_cancel" }));
    assert!(a1.snap()["error"].is_null() && a2.snap()["error"].is_null());
}

#[test]
fn verified_follows_cross_signing_after_emoji_verification() {
    let user = register("alice");
    let mut main = Client::login("main", &user.name);
    let mut console = Client::login("console", &user.name);
    let mut bystander = Client::login("bystander", &user.name);
    let xs = set_up_cross_signing(&user);

    // "main" plays the user's existing, trusted client: the test gives it trust in the
    // master key (the core has no way to create cross-signing keys itself) and signs it.
    cross_sign_device(&user, &xs, &main.device_id());
    settle(&mut [&mut main], 1500);
    assert_eq!(main.snap()["verified"], false, "a signature alone is not enough without a checked master key");
    let mut store = main.store_json();
    store["crypto"]["trusted_master"] = json!(xs.master_pub);
    main = Client::new("main", Some(store.to_string()));
    wait(&mut [&mut main], "main is verified", 30, |s| s[0]["verified"] == true);

    // The console verifies with it by emoji. That makes the console trust the master key,
    // but it only counts as verified once the main client has signed it.
    assert_eq!(console.snap()["verified"], false);
    verify(&mut console, &mut main);
    settle(&mut [&mut console, &mut main], 1500);
    assert_eq!(console.store_json()["crypto"]["trusted_master"], xs.master_pub.as_str(), "the master key was confirmed by the verification");
    assert_eq!(console.snap()["verified"], false, "not signed yet");
    cross_sign_device(&user, &xs, &console.device_id());
    wait(&mut [&mut console], "console is verified", 30, |s| s[0]["verified"] == true);

    // It survives a restart.
    console.restart();
    assert_eq!(console.snap()["verified"], true);
    wait(&mut [&mut console], "ready", 20, |s| s[0]["state"] == "ready");
    settle(&mut [&mut console], 1000);
    assert_eq!(console.snap()["verified"], true);

    // A device that was signed but never did the emoji check itself does not claim to be
    // verified: it has not confirmed the master key.
    cross_sign_device(&user, &xs, &bystander.device_id());
    settle(&mut [&mut bystander], 2000);
    assert_eq!(bystander.snap()["verified"], false);

    // If the account's master key is replaced, "verified" is withdrawn.
    let xs2 = set_up_cross_signing(&user);
    assert_ne!(xs2.master_pub, xs.master_pub);
    wait(&mut [&mut console], "verified withdrawn", 30, |s| s[0]["verified"] == false);
}
