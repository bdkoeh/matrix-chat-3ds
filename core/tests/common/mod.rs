//! Host-side test driver: plays the part of the 3DS shell. It polls both request lanes of
//! a core, performs the HTTP requests (ureq, one thread per request), feeds the answers
//! back and keeps the latest store, exactly as docs/core-api.md describes.
#![allow(dead_code)]
use hmac::{Hmac, Mac};
use mxcore::Core;
use serde_json::{json, Value};
use sha1::Sha1;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PASSWORD: &str = "mxtest-password";
pub const SERVER_NAME: &str = "mxtest.localhost";

pub fn hs() -> String {
    std::env::var("MXTEST_HS").unwrap_or_else(|_| "http://localhost:8008".into())
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// A name that no earlier test run has used.
pub fn unique(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    format!("{prefix}{}x{}", now_ms() % 100_000_000, N.fetch_add(1, Ordering::SeqCst))
}

pub fn http(method: &str, url: &str, token: Option<&str>, body: Option<&str>, timeout_ms: u64) -> (i32, Vec<u8>) {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_millis(timeout_ms)).build();
    let mut req = agent.request(method, url);
    if let Some(t) = token {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    let res = match body {
        Some(b) => req.set("Content-Type", "application/json").send_string(b),
        None => req.call(),
    };
    let read = |r: ureq::Response| {
        let mut buf = Vec::new();
        let _ = std::io::Read::read_to_end(&mut r.into_reader(), &mut buf);
        buf
    };
    match res {
        Ok(r) => (r.status() as i32, read(r)),
        Err(ureq::Error::Status(code, r)) => (code as i32, read(r)),
        Err(e) => (0, e.to_string().into_bytes()),
    }
}

/// Direct call to the homeserver (not through a core), for test set-up and checks.
pub fn raw_status(token: &str, method: &str, path: &str, body: Option<Value>) -> (i32, Value) {
    let url = format!("{}{}", hs(), path);
    let body = body.map(|b| b.to_string());
    let (status, bytes) = http(method, &url, if token.is_empty() { None } else { Some(token) }, body.as_deref(), 30_000);
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub fn raw(token: &str, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, v) = raw_status(token, method, path, body);
    assert!((200..300).contains(&status), "{method} {path} -> {status} {v}");
    v
}

pub struct User {
    pub id: String,
    pub name: String,
    /// Access token of a separate helper login (a device without encryption keys).
    pub token: String,
}

/// Creates a user with Synapse's admin registration API (shared secret).
pub fn register(prefix: &str) -> User {
    let name = unique(prefix);
    register_named(&name)
}

pub fn register_named(name: &str) -> User {
    let secret = std::env::var("MXTEST_SECRET").expect("MXTEST_SECRET not set (run tools/test-core.sh)");
    let nonce = raw("", "GET", "/_synapse/admin/v1/register", None)["nonce"].as_str().unwrap().to_string();
    let mut mac = Hmac::<Sha1>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{nonce}\0{name}\0{PASSWORD}\0notadmin").as_bytes());
    let hex: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    let (status, v) = raw_status(
        "",
        "POST",
        "/_synapse/admin/v1/register",
        Some(json!({ "nonce": nonce, "username": name, "password": PASSWORD, "admin": false, "mac": hex })),
    );
    if status == 200 {
        return User { id: v["user_id"].as_str().unwrap().to_string(), name: name.to_string(), token: v["access_token"].as_str().unwrap().to_string() };
    }
    // Already there (created by the nio container): just log in.
    let v = raw("", "POST", "/_matrix/client/v3/login", Some(json!({
        "type": "m.login.password", "identifier": { "type": "m.id.user", "user": name }, "password": PASSWORD })));
    User { id: v["user_id"].as_str().unwrap().to_string(), name: name.to_string(), token: v["access_token"].as_str().unwrap().to_string() }
}

pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys.iter().map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), canonical(&m[*k]))).collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

pub struct Client {
    pub label: String,
    pub core: Core,
    pub store: Option<String>,
    tx: Sender<(u32, i32, Vec<u8>)>,
    rx: Receiver<(u32, i32, Vec<u8>)>,
    busy: [Option<u32>; 2],
    /// Pretend the network is down: every request fails without reaching the server.
    pub fail_network: bool,
    /// Keep back device-to-device messages from /sync until this is cleared again.
    pub hold_to_device: bool,
    held: Vec<Value>,
    /// Every to-device event the server delivered (for checks).
    pub to_device_seen: Vec<Value>,
    /// "METHOD url" of every request the core asked for.
    pub requests: Vec<String>,
    pub stores_taken: u32,
}

impl Client {
    pub fn new(label: &str, store: Option<String>) -> Client {
        let (tx, rx) = channel();
        Client {
            label: label.to_string(),
            core: Core::new(store.as_deref()),
            store,
            tx,
            rx,
            busy: [None, None],
            fail_network: false,
            hold_to_device: false,
            held: Vec::new(),
            to_device_seen: Vec::new(),
            requests: Vec::new(),
            stores_taken: 0,
        }
    }

    /// Logs in through the core and waits until it is ready.
    pub fn login(label: &str, user: &str) -> Client {
        let mut c = Client::new(label, None);
        c.cmd(json!({ "cmd": "login", "homeserver": hs(), "user": user, "password": PASSWORD, "device_name": format!("{label} (core test)") }));
        wait(&mut [&mut c], "login to finish", 30, |s| s[0]["state"] == "ready");
        c
    }

    /// Throws the running core away and starts a new one from the last saved store, as
    /// when the app is closed and opened again.
    pub fn restart(&mut self) {
        self.pump();
        let fresh = Client::new(&self.label, self.store.clone());
        *self = fresh;
    }

    pub fn cmd(&mut self, c: Value) {
        self.core.command(&c.to_string(), now_ms());
    }

    pub fn snap(&self) -> Value {
        serde_json::from_str(&self.core.snapshot()).expect("snapshot is JSON")
    }

    pub fn store_json(&self) -> Value {
        serde_json::from_str(self.store.as_deref().expect("a store was saved")).expect("store is JSON")
    }

    pub fn token(&self) -> String {
        self.store_json()["session"]["access_token"].as_str().unwrap().to_string()
    }

    pub fn device_id(&self) -> String {
        self.snap()["device_id"].as_str().unwrap().to_string()
    }

    fn tamper_sync(&mut self, body: Vec<u8>) -> Vec<u8> {
        let Ok(mut v) = serde_json::from_slice::<Value>(&body) else { return body };
        let events = v.get_mut("to_device").and_then(|t| t.get_mut("events")).and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default();
        self.to_device_seen.extend(events.iter().cloned());
        self.held.extend(events);
        if !self.hold_to_device && !self.held.is_empty() {
            v["to_device"] = json!({ "events": std::mem::take(&mut self.held) });
        }
        v.to_string().into_bytes()
    }

    /// One turn of the shell's loop.
    pub fn pump(&mut self) {
        for lane in 0..2 {
            if self.busy[lane].is_some() {
                assert!(self.core.poll_request(lane as i32, now_ms()).is_none(), "second request on a busy lane");
                continue;
            }
            let Some(text) = self.core.poll_request(lane as i32, now_ms()) else { continue };
            let req: Value = serde_json::from_str(&text).expect("request is JSON");
            let id = req["id"].as_u64().unwrap() as u32;
            let method = req["method"].as_str().unwrap().to_string();
            let url = req["url"].as_str().unwrap().to_string();
            let token = req["token"].as_str().map(str::to_string);
            let body = req["body"].as_str().map(str::to_string);
            let timeout = req["timeout_ms"].as_u64().unwrap();
            if lane == 0 {
                assert!(url.contains("/sync?"), "lane 0 carries only /sync");
            } else {
                assert!(!url.contains("/sync?"), "/sync belongs on lane 0");
            }
            self.requests.push(format!("{method} {url}"));
            self.busy[lane] = Some(id);
            let tx = self.tx.clone();
            if self.fail_network {
                let _ = tx.send((id, 0, b"no network (test)".to_vec()));
                continue;
            }
            std::thread::spawn(move || {
                let (status, bytes) = http(&method, &url, token.as_deref(), body.as_deref(), timeout);
                let _ = tx.send((id, status, bytes));
            });
        }
        while let Ok((id, status, mut body)) = self.rx.try_recv() {
            if self.busy[0] == Some(id) {
                self.busy[0] = None;
                if status == 200 {
                    body = self.tamper_sync(body);
                }
            } else if self.busy[1] == Some(id) {
                self.busy[1] = None;
            }
            self.core.on_response(id, status, &body, now_ms());
            if let Some(s) = self.core.take_store() {
                self.store = Some(s);
                self.stores_taken += 1;
            }
        }
        if let Some(s) = self.core.take_store() {
            self.store = Some(s);
            self.stores_taken += 1;
        }
    }
}

/// Runs all the given clients until `done` says so (it gets one snapshot per client).
pub fn wait(clients: &mut [&mut Client], what: &str, secs: u64, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let start = Instant::now();
    loop {
        for c in clients.iter_mut() {
            c.pump();
        }
        let snaps: Vec<Value> = clients.iter().map(|c| c.snap()).collect();
        if done(&snaps) {
            return snaps;
        }
        if start.elapsed() > Duration::from_secs(secs) {
            let mut dump = String::new();
            for (c, s) in clients.iter().zip(&snaps) {
                dump.push_str(&format!("\n--- {} ---\n{}\nlast requests: {:#?}\n", c.label, serde_json::to_string_pretty(s).unwrap(),
                    c.requests.iter().rev().take(12).collect::<Vec<_>>()));
            }
            panic!("timed out waiting for: {what}{dump}");
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Keeps the clients running for a while with nothing particular to wait for.
pub fn settle(clients: &mut [&mut Client], ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        for c in clients.iter_mut() {
            c.pump();
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub fn room<'a>(snap: &'a Value, id: &str) -> Option<&'a Value> {
    snap["rooms"].as_array()?.iter().find(|r| r["id"] == id)
}

/// The open room's message with this body, if any.
pub fn msg<'a>(snap: &'a Value, body: &str) -> Option<&'a Value> {
    snap["open_room"]["messages"].as_array()?.iter().find(|m| m["body"] == body)
}

pub fn has_msg(snap: &Value, body: &str, kind: &str) -> bool {
    msg(snap, body).map(|m| m["kind"] == kind && m["status"] == "sent").unwrap_or(false)
}

pub fn bodies(snap: &Value) -> Vec<String> {
    snap["open_room"]["messages"].as_array().map(|a| a.iter().map(|m| m["body"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
}

pub fn create_room(token: &str, name: Option<&str>, invite: &[&str], encrypted: Option<Value>) -> String {
    let mut body = json!({ "preset": "private_chat", "invite": invite });
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(e) = encrypted {
        body["initial_state"] = json!([{ "type": "m.room.encryption", "state_key": "", "content": e }]);
    }
    raw(token, "POST", "/_matrix/client/v3/createRoom", Some(body))["room_id"].as_str().unwrap().to_string()
}

/// All events of a room, oldest first, as the server stores them.
pub fn server_events(token: &str, room_id: &str) -> Vec<Value> {
    let v = raw(token, "GET", &format!("/_matrix/client/v3/rooms/{}/messages?dir=b&limit=200", enc(room_id)), None);
    let mut events = v["chunk"].as_array().cloned().unwrap_or_default();
    events.reverse();
    events
}

/// Waits until the server lists encryption keys for this device.
pub fn wait_device_keys(token: &str, user: &str, device: &str) {
    let start = Instant::now();
    loop {
        let v = raw(token, "POST", "/_matrix/client/v3/keys/query", Some(json!({ "device_keys": { user: [] } })));
        if v["device_keys"][user][device].is_object() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "device keys of {user} {device} never appeared");
        std::thread::sleep(Duration::from_millis(100));
    }
}
