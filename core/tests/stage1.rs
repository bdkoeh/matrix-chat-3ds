//! Stage 1: an unencrypted client. Needs the test Synapse (tools/test-core.sh).
mod common;
use common::*;
use serde_json::{json, Value};

#[test]
fn login_restart_logout() {
    let user = register("alice");

    // Wrong password: a clear error, still logged out.
    let mut bad = Client::new("bad", None);
    bad.cmd(json!({ "cmd": "login", "homeserver": hs(), "user": user.name, "password": "wrong", "device_name": "x" }));
    assert_eq!(bad.snap()["state"], "logging_in");
    let s = wait(&mut [&mut bad], "login failure", 20, |s| s[0]["state"] == "logged_out");
    assert_eq!(s[0]["error"], "Wrong username or password.");
    bad.cmd(json!({ "cmd": "clear_error" }));
    assert!(bad.snap()["error"].is_null());

    // A server that is not there.
    let mut nowhere = Client::new("nowhere", None);
    nowhere.cmd(json!({ "cmd": "login", "homeserver": "http://127.0.0.1:9", "user": "a", "password": "b" }));
    let s = wait(&mut [&mut nowhere], "unreachable server error", 30, |s| s[0]["state"] == "logged_out");
    assert!(s[0]["error"].as_str().unwrap().starts_with("Could not reach http://127.0.0.1:9"), "{}", s[0]["error"]);

    let mut a = Client::login("alice", &user.name);
    let s = a.snap();
    assert_eq!(s["user_id"], user.id.as_str());
    assert_eq!(s["homeserver"], hs().as_str());
    assert!(s["error"].is_null());
    let device = a.device_id();
    assert!(a.requests[0].ends_with("/_matrix/client/v3/login"), "{:?}", a.requests);
    let who = raw(&a.token(), "GET", "/_matrix/client/v3/account/whoami", None);
    assert_eq!(who["device_id"], device.as_str());
    let devices = raw(&a.token(), "GET", "/_matrix/client/v3/devices", None);
    assert!(devices["devices"].as_array().unwrap().iter().any(|d| d["device_id"] == device.as_str() && d["display_name"] == "alice (core test)"));

    // Restart from the saved store: no new login, same device, sync resumes from the token.
    let since = a.store_json()["since"].as_str().unwrap().to_string();
    a.restart();
    assert_eq!(a.snap()["state"], "syncing");
    wait(&mut [&mut a], "ready after restart", 20, |s| s[0]["state"] == "ready");
    assert_eq!(a.device_id(), device);
    assert!(!a.requests.iter().any(|r| r.contains("/login")), "restart must not log in again");
    assert!(a.requests.iter().any(|r| r.contains("/sync?") && r.ends_with(&format!("&since={since}"))), "{:?}", a.requests);

    // Logout: session gone locally and on the server.
    let token = a.token();
    a.cmd(json!({ "cmd": "logout" }));
    assert_eq!(a.snap()["state"], "logged_out");
    wait(&mut [&mut a], "logout request", 20, |_| raw_status(&token, "GET", "/_matrix/client/v3/account/whoami", None).0 == 401);
    a.pump();
    assert!(a.store_json()["session"].is_null());
    let mut again = Client::new("again", a.store.clone());
    assert_eq!(again.snap()["state"], "logged_out");
    again.pump();
}

#[test]
fn unencrypted_rooms_messages_invites() {
    let ua = register("alice");
    let ub = register("bob");
    raw(&ub.token, "PUT", &format!("/_matrix/client/v3/profile/{}/displayname", enc(&ub.id)), Some(json!({ "displayname": "Bob B" })));
    let mut a = Client::login("alice", &ua.name);
    let mut b = Client::login("bob", &ub.name);

    // Invite, shown first in the list with the inviter; accept.
    let room_id = create_room(&ua.token, Some("Family"), &[&ub.id], None);
    let s = wait(&mut [&mut b], "invite to appear", 20, |s| room(&s[0], &room_id).is_some());
    let r = room(&s[0], &room_id).unwrap();
    assert_eq!(r["invite"], true);
    assert_eq!(r["name"], "Family");
    assert_eq!(r["inviter"], ua.name.as_str());
    assert_eq!(r["encrypted"], false);
    b.cmd(json!({ "cmd": "accept_invite", "room_id": room_id }));
    wait(&mut [&mut a, &mut b], "bob joined", 20, |s| {
        room(&s[1], &room_id).map(|r| r["invite"] == false).unwrap_or(false) && room(&s[0], &room_id).map(|r| r["last"] == "Bob B joined").unwrap_or(false)
    });

    // Send with local echo: "sending" first, then "sent" with the server's event id.
    a.cmd(json!({ "cmd": "open_room", "room_id": room_id }));
    wait(&mut [&mut a], "room to load", 20, |s| s[0]["open_room"]["loading_older"] == false);
    a.cmd(json!({ "cmd": "send_text", "room_id": room_id, "body": "dinner at 7?" }));
    let s = a.snap();
    let m = msg(&s, "dinner at 7?").unwrap();
    assert_eq!(m["status"], "sending");
    assert_eq!(m["mine"], true);
    let s = wait(&mut [&mut a, &mut b], "message delivered", 20, |s| {
        has_msg(&s[0], "dinner at 7?", "text") && room(&s[1], &room_id).map(|r| r["unread"].as_u64().unwrap_or(0) >= 1).unwrap_or(false)
    });
    assert!(msg(&s[0], "dinner at 7?").unwrap()["id"].as_str().unwrap().starts_with('$'));
    assert_eq!(bodies(&s[0]).iter().filter(|b| *b == "dinner at 7?").count(), 1, "no duplicate echo");
    let rb = room(&s[1], &room_id).unwrap();
    assert_eq!(rb["last"], format!("{}: dinner at 7?", ua.name));
    assert_eq!(s[1]["rooms"][0]["id"], room_id.as_str());

    // Bob opens the room: history with names and state lines, then replies.
    b.cmd(json!({ "cmd": "open_room", "room_id": room_id }));
    let s = wait(&mut [&mut b], "bob's history", 20, |s| has_msg(&s[0], "dinner at 7?", "text"));
    let m = msg(&s[0], "dinner at 7?").unwrap();
    assert_eq!(m["sender_name"], ua.name.as_str());
    assert_eq!(m["mine"], false);
    assert!(bodies(&s[0]).contains(&"Bob B joined".to_string()), "{:?}", bodies(&s[0]));
    assert_eq!(s[0]["open_room"]["name"], "Family");
    b.cmd(json!({ "cmd": "mark_read", "room_id": room_id }));
    b.cmd(json!({ "cmd": "send_text", "room_id": room_id, "body": "yes!" }));
    let s = wait(&mut [&mut a, &mut b], "reply", 20, |s| has_msg(&s[0], "yes!", "text") && has_msg(&s[1], "yes!", "text"));
    assert_eq!(msg(&s[0], "yes!").unwrap()["sender_name"], "Bob B");
    assert_eq!(room(&s[1], &room_id).unwrap()["unread"], 0);
    assert_eq!(room(&s[1], &room_id).unwrap()["last"], "You: yes!");
    assert!(b.requests.iter().any(|r| r.contains("/receipt/m.read/")), "a read receipt was sent");
    wait(&mut [&mut b], "receipt to count on the server", 20, |_| {
        let v = raw(&ub.token, "GET", &format!("/_matrix/client/v3/sync?filter={}", enc("{\"room\":{\"timeline\":{\"limit\":1}}}")), None);
        v["rooms"]["join"][&room_id]["unread_notifications"]["notification_count"] == 0
    });

    // Typing notice.
    raw(&ub.token, "PUT", &format!("/_matrix/client/v3/rooms/{}/typing/{}", enc(&room_id), enc(&ub.id)), Some(json!({ "typing": true, "timeout": 20000 })));
    wait(&mut [&mut a], "typing", 20, |s| s[0]["open_room"]["typing"] == json!(["Bob B"]));
    raw(&ub.token, "PUT", &format!("/_matrix/client/v3/rooms/{}/typing/{}", enc(&room_id), enc(&ub.id)), Some(json!({ "typing": false })));
    wait(&mut [&mut a], "typing stops", 20, |s| s[0]["open_room"]["typing"] == json!([]));

    // Other kinds of message arrive as readable placeholders; emote and notice keep their kind.
    let send = |token: &str, content: Value| -> String {
        raw(token, "PUT", &format!("/_matrix/client/v3/rooms/{}/send/m.room.message/{}", enc(&room_id), unique("t")), Some(content))["event_id"].as_str().unwrap().to_string()
    };
    send(&ub.token, json!({ "msgtype": "m.image", "body": "cat.png", "url": "mxc://x/y" }));
    send(&ub.token, json!({ "msgtype": "m.file", "body": "plan.pdf", "url": "mxc://x/z" }));
    send(&ub.token, json!({ "msgtype": "m.emote", "body": "waves" }));
    send(&ub.token, json!({ "msgtype": "m.notice", "body": "robot says hi" }));
    let typo = send(&ub.token, json!({ "msgtype": "m.text", "body": "see you sono" }));
    let s = wait(&mut [&mut a], "placeholders", 20, |s| has_msg(&s[0], "see you sono", "text"));
    assert!(has_msg(&s[0], "sent a photo", "image"));
    assert!(has_msg(&s[0], "sent a file: plan.pdf", "file"));
    assert!(has_msg(&s[0], "waves", "emote"));
    assert!(has_msg(&s[0], "robot says hi", "notice"));

    // Edit, then redaction.
    send(&ub.token, json!({ "msgtype": "m.text", "body": "* see you soon", "m.new_content": { "msgtype": "m.text", "body": "see you soon" },
                            "m.relates_to": { "rel_type": "m.replace", "event_id": typo } }));
    let s = wait(&mut [&mut a], "edit applied", 20, |s| has_msg(&s[0], "see you soon", "text"));
    assert!(msg(&s[0], "see you sono").is_none() && msg(&s[0], "* see you soon").is_none());
    assert_eq!(room(&s[0], &room_id).unwrap()["last"], "Bob B: see you soon");
    raw(&ub.token, "PUT", &format!("/_matrix/client/v3/rooms/{}/redact/{}/{}", enc(&room_id), enc(&typo), unique("r")), Some(json!({})));
    let s = wait(&mut [&mut a], "redaction", 20, |s| msg(&s[0], "see you soon").is_none());
    assert!(msg(&s[0], "Message deleted").is_some());

    // Network trouble: the message waits, an error shows, and both clear when it is back.
    a.fail_network = true;
    a.cmd(json!({ "cmd": "send_text", "room_id": room_id, "body": "are you there?" }));
    let s = wait(&mut [&mut a], "network error shown", 20, |s| !s[0]["error"].is_null());
    assert_eq!(msg(&s[0], "are you there?").unwrap()["status"], "sending");
    a.fail_network = false;
    let s = wait(&mut [&mut a, &mut b], "recovery", 40, |s| has_msg(&s[0], "are you there?", "text") && has_msg(&s[1], "are you there?", "text") && s[0]["error"].is_null());
    assert_eq!(bodies(&s[1]).iter().filter(|b| *b == "are you there?").count(), 1, "sent exactly once");

    // Reopening the room after a restart loads the same history again.
    a.restart();
    let s = wait(&mut [&mut a], "ready after restart", 20, |s| s[0]["state"] == "ready");
    assert_eq!(room(&s[0], &room_id).unwrap()["name"], "Family");
    assert_eq!(room(&s[0], &room_id).unwrap()["last"], "You: are you there?");
    a.cmd(json!({ "cmd": "open_room", "room_id": room_id }));
    let s = wait(&mut [&mut a], "history after restart", 20, |s| has_msg(&s[0], "are you there?", "text"));
    assert!(has_msg(&s[0], "yes!", "text") && has_msg(&s[0], "dinner at 7?", "text"));
    assert_eq!(msg(&s[0], "yes!").unwrap()["sender_name"], "Bob B");

    // A room without a name is called after the other person; declining removes an invite.
    let dm = create_room(&ub.token, None, &[&ua.id], None);
    let s = wait(&mut [&mut a], "second invite", 20, |s| room(&s[0], &dm).is_some());
    assert_eq!(s[0]["rooms"][0]["id"], dm.as_str(), "invites come first");
    assert_eq!(room(&s[0], &dm).unwrap()["name"], "Bob B");
    assert_eq!(room(&s[0], &dm).unwrap()["inviter"], "Bob B");
    a.cmd(json!({ "cmd": "decline_invite", "room_id": dm }));
    wait(&mut [&mut a], "invite declined", 20, |s| room(&s[0], &dm).is_none());
    let dm2 = create_room(&ub.token, None, &[&ua.id], None);
    wait(&mut [&mut a], "third invite", 20, |s| room(&s[0], &dm2).is_some());
    a.cmd(json!({ "cmd": "accept_invite", "room_id": dm2 }));
    let s = wait(&mut [&mut a], "joined the unnamed room", 20, |s| room(&s[0], &dm2).map(|r| r["invite"] == false && r["name"] == "Bob B").unwrap_or(false));
    assert!(s[0]["error"].is_null());
    // Being removed from a room makes it disappear.
    raw(&ub.token, "POST", &format!("/_matrix/client/v3/rooms/{}/kick", enc(&dm2)), Some(json!({ "user_id": ua.id })));
    wait(&mut [&mut a], "room gone after kick", 20, |s| room(&s[0], &dm2).is_none());
}

#[test]
fn load_older_pages_back_to_the_start() {
    let ua = register("alice");
    let ub = register("bob");
    let room_id = create_room(&ua.token, Some("History"), &[&ub.id], None);
    raw(&ub.token, "POST", &format!("/_matrix/client/v3/join/{}", enc(&room_id)), Some(json!({})));
    for i in 1..=75 {
        let who = if i % 2 == 0 { &ua.token } else { &ub.token };
        raw(who, "PUT", &format!("/_matrix/client/v3/rooms/{}/send/m.room.message/{}", enc(&room_id), unique("t")), Some(json!({ "msgtype": "m.text", "body": format!("line {i}") })));
    }
    let mut a = Client::login("alice", &ua.name);
    assert_eq!(room(&a.snap(), &room_id).unwrap()["last"], format!("{}: line 75", ub.name));
    a.cmd(json!({ "cmd": "open_room", "room_id": room_id }));
    assert_eq!(a.snap()["open_room"]["loading_older"], true);
    let s = wait(&mut [&mut a], "first page", 20, |s| s[0]["open_room"]["loading_older"] == false);
    let first = bodies(&s[0]);
    assert_eq!(first.last().unwrap(), "line 75");
    assert!(first.len() <= 30 && first.len() >= 20, "{}", first.len());
    assert_eq!(s[0]["open_room"]["can_load_older"], true);
    let mut rounds = 0;
    loop {
        let s = a.snap();
        if s["open_room"]["can_load_older"] != true {
            break;
        }
        let before = bodies(&s).len();
        a.cmd(json!({ "cmd": "load_older", "room_id": room_id }));
        assert_eq!(a.snap()["open_room"]["loading_older"], true);
        wait(&mut [&mut a], "older page", 20, |s| s[0]["open_room"]["loading_older"] == false);
        assert!(bodies(&a.snap()).len() >= before);
        rounds += 1;
        assert!(rounds < 12);
    }
    let all = bodies(&a.snap());
    let lines: Vec<&String> = all.iter().filter(|b| b.starts_with("line ")).collect();
    let expected: Vec<String> = (1..=75).map(|i| format!("line {i}")).collect();
    assert_eq!(lines.iter().map(|s| s.as_str()).collect::<Vec<_>>(), expected.iter().map(|s| s.as_str()).collect::<Vec<_>>(), "all 75, oldest first, none twice");
    assert!(all[0].ends_with("created the room"), "{}", all[0]);
    assert!(rounds >= 2);
    // A new message still arrives at the bottom.
    raw(&ub.token, "PUT", &format!("/_matrix/client/v3/rooms/{}/send/m.room.message/{}", enc(&room_id), unique("t")), Some(json!({ "msgtype": "m.text", "body": "line 76" })));
    let s = wait(&mut [&mut a], "live message", 20, |s| has_msg(&s[0], "line 76", "text"));
    assert_eq!(bodies(&s[0]).last().unwrap(), "line 76");
}
