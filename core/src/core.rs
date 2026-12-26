//! The Matrix client itself: turns commands and HTTP responses into state, and state
//! into the next HTTP request. It performs no I/O; see docs/core-api.md.
use crate::crypto::{Crypto, Target, DEFAULT_ROTATION_MSGS, DEFAULT_ROTATION_MS, MEGOLM_ALGO};
use crate::model::*;
use crate::util::{clip, enc, localpart, str_of};
use crate::verify::Verification;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};

const TIMELINE_LIMIT: usize = 200;
const PAGE: usize = 30;
const BODY_LIMIT: usize = 4000;
const PREVIEW_LIMIT: usize = 80;
const SHARE_BATCH: usize = 20;
const CLAIM_RETRY_MS: u64 = 5 * 60 * 1000;
const NET_ERROR: &str = "Can't reach the server. Trying again...";

#[derive(PartialEq, Clone, Copy)]
enum State {
    LoggedOut,
    LoggingIn,
    Syncing,
    Ready,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub(crate) struct SessionInfo {
    pub homeserver: String,
    pub user_id: String,
    pub device_id: String,
    pub access_token: String,
}

/// The part of a room that is saved in the store.
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct RoomSaved {
    id: String,
    name: Option<String>,
    alias: Option<String>,
    /// (user id, display name) of the people the server suggests naming the room after.
    heroes: Vec<(String, String)>,
    encrypted: bool,
    rot_ms: u64,
    rot_msgs: u64,
    last: String,
    last_ts: u64,
    last_event: Option<String>,
    read_up_to: Option<String>,
    unread: u64,
    invite: bool,
    inviter: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StoreIn {
    session: Option<SessionInfo>,
    since: Option<String>,
    rooms: Vec<RoomSaved>,
    crypto: Option<Crypto>,
    txn: u64,
}

#[derive(Serialize)]
struct StoreOut<'a> {
    v: u32,
    session: &'a Option<SessionInfo>,
    since: &'a Option<String>,
    rooms: Vec<&'a RoomSaved>,
    crypto: &'a Option<Crypto>,
    txn: u64,
}

struct Enc {
    session_id: String,
    ciphertext: String,
}

struct Msg {
    id: String,
    sender: String,
    ts: u64,
    kind: &'static str,
    body: String,
    status: &'static str,
    enc: Option<Box<Enc>>,
}

struct Member {
    name: Option<String>,
    /// 1 = joined, 2 = invited, 0 = gone.
    state: u8,
}

#[derive(Default)]
struct Room {
    s: RoomSaved,
    members: BTreeMap<String, Member>,
    members_loaded: bool,
    typing: Vec<String>,
    timeline: Vec<Msg>,
    prev_batch: Option<String>,
    loading: bool,
    trimmed: bool,
    /// The newest event when it could not be decrypted yet (for the room list preview).
    pending_preview: Option<(Enc, String)>,
}

impl Room {
    fn name_of(&self, user: &str) -> String {
        if let Some(m) = self.members.get(user) {
            if let Some(n) = &m.name {
                if !n.trim().is_empty() {
                    return clip(n.trim(), 40);
                }
            }
        }
        if let Some((_, n)) = self.s.heroes.iter().find(|(u, _)| u == user) {
            if !n.is_empty() {
                return n.clone();
            }
        }
        localpart(user).to_string()
    }

    fn display_name(&self, me: &str) -> String {
        if let Some(n) = &self.s.name {
            if !n.trim().is_empty() {
                return clip(n.trim(), 60);
            }
        }
        if let Some(a) = &self.s.alias {
            if !a.is_empty() {
                return clip(a, 60);
            }
        }
        let mut names: Vec<String> = self
            .s
            .heroes
            .iter()
            .filter(|(u, _)| u != me)
            .map(|(u, n)| if n.is_empty() { localpart(u).to_string() } else { n.clone() })
            .collect();
        if names.is_empty() {
            names = self
                .members
                .iter()
                .filter(|(u, m)| u.as_str() != me && m.state != 0)
                .take(3)
                .map(|(u, _)| self.name_of(u))
                .collect();
        }
        if names.is_empty() {
            if let Some(inviter) = &self.s.inviter {
                return inviter.clone();
            }
            return "Empty room".into();
        }
        match names.len() {
            1 => names.remove(0),
            2 => format!("{} and {}", names[0], names[1]),
            _ => {
                let last = names.pop().unwrap_or_default();
                format!("{} and {}", names.join(", "), last)
            }
        }
    }

    fn joined_members(&self) -> Vec<String> {
        self.members.iter().filter(|(_, m)| m.state == 1).map(|(u, _)| u.clone()).collect()
    }
}

pub(crate) enum Kind {
    WellKnown,
    Login,
    Ignore,
    KeysUpload,
    KeysQuery(Vec<String>),
    KeysClaim(Vec<(String, String)>),
    ShareKeys { room: String, session_id: String, targets: Vec<(String, String, String)> },
    Verification,
    Send { room: String, txn: String },
    Messages { room: String, initial: bool },
    Members { room: String },
    Join { room: String },
    Leave { room: String },
    Receipt,
}

pub(crate) struct Req {
    id: u32,
    method: &'static str,
    url: String,
    token: Option<String>,
    body: Option<String>,
    timeout_ms: u32,
    kind: Kind,
    attempts: u32,
    not_before: u64,
}

struct Outgoing {
    room: String,
    txn: String,
    body: String,
}

struct LoginCtx {
    base: String,
    user: String,
    password: String,
    device_name: String,
}

pub struct Core {
    state: State,
    error: Option<String>,
    error_is_net: bool,
    pub(crate) session: Option<SessionInfo>,
    since: Option<String>,
    rooms: BTreeMap<String, Room>,
    open: Option<String>,
    pub(crate) crypto: Option<Crypto>,
    gen: u32,
    store_dirty: bool,
    /// The last sync delivered one-time messages; do not sync again until the result has
    /// been handed to the shell for saving (the server deletes them on the next sync).
    hold_sync: bool,
    next_id: u32,
    pub(crate) txn: u64,
    sync_inflight: Option<u32>,
    sync_discard: bool,
    sync_fail: u32,
    sync_not_before: u64,
    ignore_counts_for: Option<u32>,
    queue: VecDeque<Req>,
    inflight: Option<Req>,
    retry: Option<Req>,
    upload_not_before: u64,
    outbox: VecDeque<Outgoing>,
    login: Option<LoginCtx>,
    claim_failed: BTreeMap<(String, String), u64>,
    pub(crate) verif: Option<Verification>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Command {
    cmd: String,
    homeserver: String,
    user: String,
    password: String,
    device_name: String,
    room_id: String,
    body: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Decrypted {
    #[serde(rename = "type", deserialize_with = "lenient_d")]
    kind: String,
    #[serde(deserialize_with = "lenient_d")]
    content: Content,
    #[serde(deserialize_with = "lenient")]
    room_id: Option<String>,
}

fn decrypt_event(crypto: Option<&mut Crypto>, room_id: &str, sender: &str, session_id: &str, ciphertext: &str) -> Result<(String, Content), String> {
    let crypto = crypto.ok_or("Unable to decrypt")?;
    let plain = crypto.decrypt_room(room_id, session_id, ciphertext, sender)?;
    let d: Decrypted = serde_json::from_slice(&plain).map_err(|_| "Unable to decrypt: unreadable content")?;
    if d.room_id.as_deref() != Some(room_id) {
        return Err("Unable to decrypt: the message belongs to another room".into());
    }
    Ok((d.kind, d.content))
}

/// Removes the quoted lines that clients put in front of a reply for old clients.
fn strip_reply(body: &str) -> &str {
    if !body.starts_with("> ") {
        return body;
    }
    let mut rest = body;
    while rest.starts_with('>') {
        match rest.find('\n') {
            Some(i) => rest = &rest[i + 1..],
            None => return body,
        }
    }
    let rest = rest.trim_start_matches('\n');
    if rest.is_empty() { body } else { rest }
}

/// Readable form of a message-like event: (kind, body).
fn render_message(kind: &str, c: &Content) -> Option<(&'static str, String)> {
    if kind == "m.sticker" {
        return Some(("image", "sent a sticker".into()));
    }
    if kind != "m.room.message" {
        return None;
    }
    let body = c.body.as_deref().unwrap_or("");
    let is_reply = c.relates_to.as_ref().map(|r| r.in_reply_to.is_some()).unwrap_or(false);
    let text = clip(if is_reply { strip_reply(body) } else { body }, BODY_LIMIT);
    let named = |what: &str| {
        let name = c.filename.as_deref().unwrap_or(body);
        if name.trim().is_empty() { what.to_string() } else { format!("{what}: {}", clip(name, 60)) }
    };
    Some(match c.msgtype.as_deref() {
        Some("m.text") => ("text", text),
        Some("m.emote") => ("emote", text),
        Some("m.notice") => ("notice", text),
        Some("m.image") => ("image", "sent a photo".into()),
        Some("m.video") => ("file", named("sent a video")),
        Some("m.audio") => ("file", named("sent an audio clip")),
        Some("m.file") => ("file", named("sent a file")),
        Some("m.location") => ("file", "shared a location".into()),
        Some(t) if t.starts_with("m.key.verification") => return None,
        Some(_) if !text.is_empty() => ("text", text),
        Some(_) => ("file", "sent something this app cannot show".into()),
        None => ("notice", "Message deleted".into()),
    })
}

fn preview(room: &Room, me: &str, sender: &str, kind: &str, body: &str) -> String {
    let who = if sender == me { "You".to_string() } else { room.name_of(sender) };
    let text = match kind {
        "state" => body.to_string(),
        "emote" => format!("* {who} {body}"),
        "image" | "file" => format!("{who} {body}"),
        "undecryptable" => "Encrypted message".to_string(),
        _ => format!("{who}: {body}"),
    };
    clip(&text.replace('\n', " "), PREVIEW_LIMIT)
}

fn render_state(room: &Room, ev: &Event) -> Option<String> {
    let actor = room.name_of(&ev.sender);
    match ev.kind.as_str() {
        "m.room.member" => {
            let target = ev.state_key.as_deref()?;
            let name = match ev.content.displayname.as_deref() {
                Some(n) if !n.trim().is_empty() => clip(n.trim(), 40),
                _ => room.name_of(target),
            };
            let prev = ev.unsigned.prev_content.as_ref();
            let prev_m = prev.and_then(|p| p.membership.as_deref());
            Some(match ev.content.membership.as_deref()? {
                "join" if prev_m == Some("join") => {
                    let old = prev.and_then(|p| p.displayname.as_deref());
                    let new = ev.content.displayname.as_deref();
                    if old == new {
                        return None;
                    }
                    format!("{} is now called {}", clip(old.unwrap_or(localpart(target)), 40), name)
                }
                "join" => format!("{name} joined"),
                "invite" => format!("{name} was invited"),
                "leave" if ev.sender == target && prev_m == Some("invite") => format!("{name} declined the invitation"),
                "leave" if ev.sender == target => format!("{name} left"),
                "leave" if prev_m == Some("ban") => format!("{name} was unbanned"),
                "leave" if prev_m == Some("invite") => format!("{name}'s invitation was withdrawn"),
                "leave" => format!("{name} was removed"),
                "ban" => format!("{name} was banned"),
                _ => return None,
            })
        }
        "m.room.name" => Some(match ev.content.name.as_deref() {
            Some(n) if !n.trim().is_empty() => format!("{actor} named the room {}", clip(n.trim(), 60)),
            _ => format!("{actor} removed the room name"),
        }),
        "m.room.encryption" => Some("Encryption was turned on".into()),
        "m.room.create" => Some(format!("{actor} created the room")),
        _ => None,
    }
}

fn apply_state(room: &mut Room, mut crypto: Option<&mut Crypto>, ev: &Event) {
    let Some(state_key) = ev.state_key.as_deref() else { return };
    match ev.kind.as_str() {
        "m.room.name" => room.s.name = ev.content.name.clone().filter(|n| !n.trim().is_empty()),
        "m.room.canonical_alias" => room.s.alias = ev.content.alias.clone().filter(|a| !a.is_empty()),
        "m.room.encryption" => {
            // Once a room is encrypted it stays encrypted, whatever later events say.
            if !room.s.encrypted {
                room.s.encrypted = true;
                room.s.rot_ms = ev.content.rotation_period_ms.unwrap_or(DEFAULT_ROTATION_MS).clamp(60_000, DEFAULT_ROTATION_MS);
                room.s.rot_msgs = ev.content.rotation_period_msgs.unwrap_or(DEFAULT_ROTATION_MSGS).clamp(1, DEFAULT_ROTATION_MSGS);
            }
        }
        "m.room.member" => {
            let state = match ev.content.membership.as_deref() {
                Some("join") => 1,
                Some("invite") => 2,
                _ => 0,
            };
            let name = ev.content.displayname.clone().filter(|n| !n.trim().is_empty());
            let was = room.members.get(state_key).map(|m| m.state);
            if let Some(n) = &name {
                if let Some(h) = room.s.heroes.iter_mut().find(|(u, _)| u == state_key) {
                    h.1 = clip(n.trim(), 40);
                }
            }
            if state == 0 {
                if let Some(m) = room.members.get_mut(state_key) {
                    m.state = 0;
                }
                if room.s.encrypted && was != Some(0) {
                    if let Some(c) = crypto.as_deref_mut() {
                        c.request_rotation(&room.s.id);
                    }
                }
            } else {
                room.members.insert(state_key.to_string(), Member { name, state });
            }
        }
        _ => {}
    }
}

/// Adds a message to a list, replacing our own "sending" copy if this is its echo.
fn push_msg(target: &mut Vec<Msg>, msg: Msg, transaction_id: Option<&str>) {
    if let Some(tid) = transaction_id {
        if let Some(m) = target.iter_mut().find(|m| m.id == tid) {
            m.id = msg.id;
            m.ts = msg.ts;
            m.status = "sent";
            return;
        }
    }
    if !msg.id.is_empty() && target.iter().any(|m| m.id == msg.id) {
        return;
    }
    target.push(msg);
}

/// Processes one timeline event. `live` events (from /sync) update the room's state and
/// preview; history (from /messages) only produces messages. Messages go to `target`
/// when `collect` is set.
fn ingest(room: &mut Room, target: &mut Vec<Msg>, mut crypto: Option<&mut Crypto>, me: &str, ev: &Event, live: bool, collect: bool) {
    let id = ev.event_id.clone().unwrap_or_default();
    if live {
        apply_state(room, crypto.as_deref_mut(), ev);
    }
    let redacted = ev.unsigned.redacted_because.is_some();
    let mut kind: &str = &ev.kind;
    let mut content: &Content = &ev.content;
    let decrypted: (String, Content);
    let mut failed: Option<(String, Enc)> = None;

    if kind == "m.room.encrypted" && ev.state_key.is_none() && !redacted {
        let session_id = content.session_id.clone().unwrap_or_default();
        let ciphertext = content.ciphertext.clone().unwrap_or_default();
        let result = if content.algorithm.as_deref() != Some(MEGOLM_ALGO) {
            Err("Unable to decrypt: unsupported kind of encryption".to_string())
        } else {
            decrypt_event(crypto.as_deref_mut(), &room.s.id, &ev.sender, &session_id, &ciphertext)
        };
        match result {
            Ok(d) => {
                decrypted = d;
                kind = &decrypted.0;
                content = &decrypted.1;
            }
            Err(reason) => failed = Some((reason, Enc { session_id, ciphertext })),
        }
    }

    let rendered: Option<(&'static str, String)>;
    let mut enc_info = None;
    if let Some((reason, e)) = failed {
        if live {
            room.pending_preview = Some((Enc { session_id: e.session_id.clone(), ciphertext: e.ciphertext.clone() }, ev.sender.clone()));
        }
        rendered = Some(("undecryptable", reason));
        enc_info = Some(Box::new(e));
    } else if kind == "m.room.redaction" {
        let target_id = ev.redacts.as_deref().or(content.redacts.as_deref()).unwrap_or("");
        if let Some(m) = target.iter_mut().find(|m| m.id == target_id && !target_id.is_empty()) {
            m.kind = "notice";
            m.body = "Message deleted".into();
            m.enc = None;
        }
        if live && room.s.last_event.as_deref() == Some(target_id) {
            room.s.last = "Message deleted".into();
        }
        return;
    } else if kind == "m.room.message"
        && content.relates_to.as_ref().and_then(|r| r.rel_type.as_deref()) == Some("m.replace")
    {
        // An edit: change the original message instead of showing a new one.
        let target_id = content.relates_to.as_ref().and_then(|r| r.event_id.as_deref()).unwrap_or("");
        let replacement = Content {
            msgtype: content.new_content.as_ref().and_then(|n| n.msgtype.clone()).or(content.msgtype.clone()),
            body: content.new_content.as_ref().and_then(|n| n.body.clone()),
            ..Default::default()
        };
        if replacement.body.is_some() && !target_id.is_empty() {
            if let Some((k, body)) = render_message("m.room.message", &replacement) {
                if live && room.s.last_event.as_deref() == Some(target_id) {
                    room.s.last = preview(room, me, &ev.sender, k, &body);
                }
                if let Some(m) = target.iter_mut().find(|m| m.id == target_id && m.sender == ev.sender) {
                    m.kind = k;
                    m.body = body;
                }
            }
        }
        return;
    } else if redacted && (kind == "m.room.message" || kind == "m.room.encrypted" || kind == "m.sticker") {
        rendered = Some(("notice", "Message deleted".into()));
    } else if ev.state_key.is_some() {
        rendered = render_state(room, ev).map(|b| ("state", b));
    } else {
        rendered = render_message(kind, content);
    }

    let Some((k, body)) = rendered else { return };
    if live {
        if k != "undecryptable" {
            room.pending_preview = None;
        }
        room.s.last = preview(room, me, &ev.sender, k, &body);
        room.s.last_ts = ev.origin_server_ts;
        if !id.is_empty() {
            room.s.last_event = Some(id.clone());
        }
    }
    if collect {
        let msg = Msg { id, sender: ev.sender.clone(), ts: ev.origin_server_ts, kind: k, body, status: "sent", enc: enc_info };
        push_msg(target, msg, ev.unsigned.transaction_id.as_deref());
    }
}

fn parse_homeserver(input: &str) -> (Option<String>, String) {
    let s = input.trim().trim_end_matches('/');
    if s.starts_with("http://") || s.starts_with("https://") {
        (None, s.to_string())
    } else if s.contains(':') {
        (None, format!("https://{s}"))
    } else {
        (Some(format!("https://{s}/.well-known/matrix/client")), format!("https://{s}"))
    }
}

impl Core {
    pub fn new(store_json: Option<&str>) -> Core {
        let mut core = Core {
            state: State::LoggedOut,
            error: None,
            error_is_net: false,
            session: None,
            since: None,
            rooms: BTreeMap::new(),
            open: None,
            crypto: None,
            gen: 1,
            store_dirty: false,
            hold_sync: false,
            next_id: 1,
            txn: 0,
            sync_inflight: None,
            sync_discard: false,
            sync_fail: 0,
            sync_not_before: 0,
            ignore_counts_for: None,
            queue: VecDeque::new(),
            inflight: None,
            retry: None,
            upload_not_before: 0,
            outbox: VecDeque::new(),
            login: None,
            claim_failed: BTreeMap::new(),
            verif: None,
        };
        let Some(text) = store_json else { return core };
        if text.trim().is_empty() {
            return core;
        }
        let store: StoreIn = match serde_json::from_str(text) {
            Ok(s) => s,
            Err(_) => {
                core.error = Some("The saved session could not be read. Please sign in again.".into());
                return core;
            }
        };
        let Some(session) = store.session else { return core };
        let mut crypto = store.crypto;
        if let Some(c) = crypto.as_mut() {
            if c.load().is_err() {
                core.error = Some("The saved encryption keys could not be read. Please sign in again.".into());
                return core;
            }
        }
        // Check our own device list (and with it "verified") once per start.
        if let Some(c) = crypto.as_mut() {
            c.mark_changed(&session.user_id);
        }
        core.session = Some(session);
        core.crypto = crypto;
        core.since = store.since;
        core.txn = store.txn;
        for s in store.rooms {
            core.rooms.insert(s.id.clone(), Room { s, ..Default::default() });
        }
        core.state = State::Syncing;
        core
    }

    pub fn generation(&self) -> u32 {
        self.gen
    }

    fn touch(&mut self) {
        self.gen = self.gen.wrapping_add(1);
    }

    pub(crate) fn bump(&mut self) {
        self.touch();
    }

    pub(crate) fn set_error(&mut self, text: &str) {
        self.error = Some(text.to_string());
        self.error_is_net = false;
        self.touch();
    }

    fn me(&self) -> String {
        self.session.as_ref().map(|s| s.user_id.clone()).unwrap_or_default()
    }

    fn api(&self, path: &str) -> String {
        let base = self.session.as_ref().map(|s| s.homeserver.as_str()).unwrap_or("");
        format!("{base}/_matrix/client/v3{path}")
    }

    pub(crate) fn next_txn(&mut self, now: u64) -> String {
        self.txn += 1;
        self.store_dirty = true;
        format!("m3ds{}x{}", now, self.txn)
    }

    fn req(&self, method: &'static str, url: String, body: Option<Value>, kind: Kind) -> Req {
        Req {
            id: 0,
            method,
            url,
            token: self.session.as_ref().map(|s| s.access_token.clone()),
            body: body.map(|b| b.to_string()),
            timeout_ms: 30_000,
            kind,
            attempts: 0,
            not_before: 0,
        }
    }

    fn enqueue(&mut self, method: &'static str, url: String, body: Option<Value>, kind: Kind) {
        let r = self.req(method, url, body, kind);
        self.queue.push_back(r);
    }

    /// Queues a to-device message. `messages` is `{user: {device: content}}`.
    pub(crate) fn queue_to_device(&mut self, event_type: &str, messages: Value, now: u64) {
        let txn = self.next_txn(now);
        let url = self.api(&format!("/sendToDevice/{}/{}", enc(event_type), enc(&txn)));
        self.enqueue("PUT", url, Some(json!({ "messages": messages })), Kind::Verification);
    }

    // ------------------------------------------------------------------ commands

    pub fn command(&mut self, text: &str, now: u64) {
        self.touch();
        let Ok(cmd) = serde_json::from_str::<Command>(text) else {
            self.set_error("Internal error: unreadable command.");
            return;
        };
        self.error = None;
        self.error_is_net = false;
        match cmd.cmd.as_str() {
            "clear_error" => {}
            "login" => self.cmd_login(cmd),
            "logout" => self.cmd_logout(),
            _ if self.session.is_none() => self.set_error("Please sign in first."),
            "open_room" => self.cmd_open(&cmd.room_id),
            "close_room" => self.close_room(),
            "send_text" => self.cmd_send(&cmd.room_id, &cmd.body, now),
            "load_older" => self.cmd_load_older(&cmd.room_id),
            "mark_read" => self.cmd_mark_read(&cmd.room_id),
            "accept_invite" => {
                if self.rooms.get(&cmd.room_id).map(|r| r.s.invite).unwrap_or(false) {
                    let url = self.api(&format!("/join/{}", enc(&cmd.room_id)));
                    self.enqueue("POST", url, Some(json!({})), Kind::Join { room: cmd.room_id });
                } else {
                    self.set_error("That invitation is no longer there.");
                }
            }
            "decline_invite" => {
                if self.rooms.get(&cmd.room_id).map(|r| r.s.invite).unwrap_or(false) {
                    let url = self.api(&format!("/rooms/{}/leave", enc(&cmd.room_id)));
                    self.enqueue("POST", url, Some(json!({})), Kind::Leave { room: cmd.room_id });
                } else {
                    self.set_error("That invitation is no longer there.");
                }
            }
            "verify_start" => self.verify_start(now),
            "verify_accept" => self.verify_accept(now),
            "verify_confirm" => self.verify_confirm(now),
            "verify_cancel" => self.verify_cancel(now),
            _ => self.set_error("Internal error: unknown command."),
        }
    }

    fn cmd_login(&mut self, cmd: Command) {
        if self.session.is_some() {
            self.set_error("Already signed in. Sign out first.");
            return;
        }
        if self.state == State::LoggingIn {
            return;
        }
        if cmd.homeserver.trim().is_empty() || cmd.user.trim().is_empty() || cmd.password.is_empty() {
            self.set_error("Enter the server, your username and your password.");
            return;
        }
        let (well_known, base) = parse_homeserver(&cmd.homeserver);
        self.login = Some(LoginCtx {
            base,
            user: cmd.user.trim().to_string(),
            password: cmd.password,
            device_name: if cmd.device_name.is_empty() { "Matrix Chat 3DS".into() } else { cmd.device_name },
        });
        self.state = State::LoggingIn;
        match well_known {
            Some(url) => {
                let mut r = self.req("GET", url, None, Kind::WellKnown);
                r.timeout_ms = 10_000;
                self.queue.push_back(r);
            }
            None => self.queue_login(),
        }
    }

    fn queue_login(&mut self) {
        let Some(l) = &self.login else { return };
        let body = json!({
            "type": "m.login.password",
            "identifier": { "type": "m.id.user", "user": l.user },
            "password": l.password,
            "initial_device_display_name": l.device_name,
        });
        let url = format!("{}/_matrix/client/v3/login", l.base);
        let r = self.req("POST", url, Some(body), Kind::Login);
        self.queue.push_back(r);
    }

    fn cmd_logout(&mut self) {
        let Some(session) = self.session.clone() else {
            self.login = None;
            self.queue.clear();
            self.retry = None;
            self.state = State::LoggedOut;
            return;
        };
        let url = self.api("/logout");
        self.reset_session();
        let mut r = self.req("POST", url, Some(json!({})), Kind::Ignore);
        r.token = Some(session.access_token);
        self.queue.push_back(r);
    }

    /// Forgets everything about the signed-in account.
    fn reset_session(&mut self) {
        self.session = None;
        self.since = None;
        self.rooms.clear();
        self.open = None;
        self.crypto = None;
        self.queue.clear();
        self.retry = None;
        self.outbox.clear();
        self.login = None;
        self.verif = None;
        self.claim_failed.clear();
        if let Some(r) = self.inflight.as_mut() {
            r.kind = Kind::Ignore;
        }
        if self.sync_inflight.is_some() {
            self.sync_discard = true;
        }
        self.hold_sync = false;
        self.sync_fail = 0;
        self.sync_not_before = 0;
        self.state = State::LoggedOut;
        self.store_dirty = true;
        self.touch();
    }

    fn close_room(&mut self) {
        if let Some(id) = self.open.take() {
            if let Some(room) = self.rooms.get_mut(&id) {
                room.timeline = Vec::new();
                room.prev_batch = None;
                room.loading = false;
                room.trimmed = false;
            }
        }
    }

    fn cmd_open(&mut self, room_id: &str) {
        if self.open.as_deref() == Some(room_id) {
            return;
        }
        self.close_room();
        let Some(room) = self.rooms.get_mut(room_id) else {
            self.set_error("That room is no longer available.");
            return;
        };
        if room.s.invite {
            self.set_error("Accept the invitation first.");
            return;
        }
        room.loading = true;
        self.open = Some(room_id.to_string());
        // Local "sending" copies of messages still on their way stay visible.
        let pending: Vec<Msg> = self
            .outbox
            .iter()
            .filter(|o| o.room == room_id)
            .map(|o| Msg { id: o.txn.clone(), sender: String::new(), ts: 0, kind: "text", body: o.body.clone(), status: "sending", enc: None })
            .collect();
        let me = self.me();
        if let Some(room) = self.rooms.get_mut(room_id) {
            for mut m in pending {
                m.sender = me.clone();
                room.timeline.push(m);
            }
        }
        self.queue_messages(room_id, true);
    }

    fn queue_messages(&mut self, room_id: &str, initial: bool) {
        let mut url = self.api(&format!(
            "/rooms/{}/messages?dir=b&limit={}&filter={}",
            enc(room_id),
            PAGE,
            enc("{\"lazy_load_members\":true}")
        ));
        if !initial {
            if let Some(from) = self.rooms.get(room_id).and_then(|r| r.prev_batch.as_deref()) {
                url.push_str("&from=");
                url.push_str(&enc(from));
            }
        }
        self.enqueue("GET", url, None, Kind::Messages { room: room_id.to_string(), initial });
    }

    fn cmd_load_older(&mut self, room_id: &str) {
        if self.open.as_deref() != Some(room_id) {
            return;
        }
        let Some(room) = self.rooms.get_mut(room_id) else { return };
        if room.loading || room.prev_batch.is_none() || room.trimmed || room.timeline.len() >= TIMELINE_LIMIT {
            return;
        }
        room.loading = true;
        self.queue_messages(room_id, false);
    }

    fn cmd_send(&mut self, room_id: &str, body: &str, now: u64) {
        if body.trim().is_empty() {
            return;
        }
        let me = self.me();
        let txn = self.next_txn(now);
        let is_open = self.open.as_deref() == Some(room_id);
        let Some(room) = self.rooms.get_mut(room_id) else {
            self.set_error("That room is no longer available.");
            return;
        };
        if room.s.invite {
            self.set_error("Accept the invitation first.");
            return;
        }
        if is_open {
            room.timeline.push(Msg { id: txn.clone(), sender: me.clone(), ts: now, kind: "text", body: clip(body, BODY_LIMIT), status: "sending", enc: None });
        }
        room.s.last = preview(room, &me, &me, "text", body);
        room.s.last_ts = now;
        self.outbox.push_back(Outgoing { room: room_id.to_string(), txn, body: body.to_string() });
    }

    fn cmd_mark_read(&mut self, room_id: &str) {
        let Some(room) = self.rooms.get_mut(room_id) else { return };
        if room.s.unread != 0 {
            room.s.unread = 0;
            self.store_dirty = true;
        }
        let Some(event) = room.s.last_event.clone() else { return };
        if !event.starts_with('$') || room.s.read_up_to.as_deref() == Some(event.as_str()) {
            return;
        }
        room.s.read_up_to = Some(event.clone());
        self.store_dirty = true;
        let url = self.api(&format!("/rooms/{}/receipt/m.read/{}", enc(room_id), enc(&event)));
        self.enqueue("POST", url, Some(json!({})), Kind::Receipt);
    }

    // ------------------------------------------------------------------ requests

    pub fn poll_request(&mut self, lane: i32, now: u64) -> Option<String> {
        let req = if lane == 0 { self.poll_sync(now) } else { self.poll_lane1(now) };
        req.map(|r| r.to_string())
    }

    fn poll_sync(&mut self, now: u64) -> Option<Value> {
        if self.sync_inflight.is_some() || self.hold_sync || now < self.sync_not_before {
            return None;
        }
        let session = self.session.as_ref()?;
        let filter = "{\"presence\":{\"not_types\":[\"*\"]},\"account_data\":{\"not_types\":[\"*\"]},\"room\":{\"account_data\":{\"not_types\":[\"*\"]},\"ephemeral\":{\"types\":[\"m.typing\"]},\"state\":{\"lazy_load_members\":true},\"timeline\":{\"limit\":20,\"lazy_load_members\":true}}}";
        let long_poll = self.since.is_some() && self.state == State::Ready;
        let mut url = self.api(&format!("/sync?filter={}&timeout={}", enc(filter), if long_poll { 30_000 } else { 0 }));
        if let Some(since) = &self.since {
            url.push_str("&since=");
            url.push_str(&enc(since));
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.sync_inflight = Some(id);
        Some(json!({ "id": id, "method": "GET", "url": url, "token": session.access_token, "body": null,
                     "timeout_ms": if long_poll { 45_000 } else { 90_000 } }))
    }

    fn poll_lane1(&mut self, now: u64) -> Option<Value> {
        self.verify_tick(now);
        if self.inflight.is_some() {
            return None;
        }
        let mut req = None;
        if let Some(r) = &self.retry {
            if now < r.not_before {
                return None;
            }
            req = self.retry.take();
        }
        if req.is_none() {
            req = self.queue.pop_front();
        }
        if req.is_none() {
            req = self.maintenance(now);
        }
        if req.is_none() {
            req = self.advance_outbox(now);
        }
        let mut req = req?;
        if req.id == 0 {
            req.id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
        }
        let out = json!({ "id": req.id, "method": req.method, "url": req.url, "token": req.token,
                          "body": req.body, "timeout_ms": req.timeout_ms });
        self.inflight = Some(req);
        Some(out)
    }

    /// Background encryption housekeeping: publishing keys, refreshing our own device list.
    fn maintenance(&mut self, now: u64) -> Option<Req> {
        let session = self.session.clone()?;
        let crypto = self.crypto.as_mut()?;
        if crypto.wants_upload() && now >= self.upload_not_before {
            if let Some(body) = crypto.upload_body(&session.user_id, &session.device_id) {
                self.store_dirty = true;
                let url = self.api("/keys/upload");
                return Some(self.req("POST", url, Some(body), Kind::KeysUpload));
            }
        }
        let crypto = self.crypto.as_mut()?;
        crypto.track(&session.user_id);
        if crypto.needs_query(&session.user_id, now) {
            return Some(self.keys_query(vec![session.user_id.clone()], now));
        }
        None
    }

    fn keys_query(&mut self, users: Vec<String>, now: u64) -> Req {
        if let Some(c) = self.crypto.as_mut() {
            c.note_query_sent(&users, now);
        }
        let mut map = serde_json::Map::new();
        for u in &users {
            map.insert(u.clone(), json!([]));
        }
        let url = self.api("/keys/query");
        self.req("POST", url, Some(json!({ "device_keys": map, "timeout": 10_000 })), Kind::KeysQuery(users))
    }

    fn fail_front(&mut self, text: &str) {
        if let Some(out) = self.outbox.pop_front() {
            if let Some(room) = self.rooms.get_mut(&out.room) {
                if let Some(m) = room.timeline.iter_mut().find(|m| m.id == out.txn) {
                    m.status = "failed";
                }
            }
        }
        self.set_error(text);
    }

    /// Works out the next request needed to get the oldest waiting message sent. For an
    /// encrypted room that is, in order: load the member list, fetch members' device
    /// lists, open Olm sessions with devices that lack one, give every device the room
    /// key, and finally send the encrypted message.
    fn advance_outbox(&mut self, now: u64) -> Option<Req> {
        let session = self.session.clone()?;
        let (room_id, txn, body) = {
            let out = self.outbox.front()?;
            (out.room.clone(), out.txn.clone(), out.body.clone())
        };
        let Some(room) = self.rooms.get(&room_id) else {
            self.fail_front("The message was not sent: the room is gone.");
            return None;
        };
        let content = json!({ "msgtype": "m.text", "body": body });
        if !room.s.encrypted {
            let url = self.api(&format!("/rooms/{}/send/m.room.message/{}", enc(&room_id), enc(&txn)));
            return Some(self.req("PUT", url, Some(content), Kind::Send { room: room_id, txn }));
        }
        if self.crypto.is_none() {
            self.fail_front("The message was not sent: encryption is not set up on this device.");
            return None;
        }
        if !room.members_loaded {
            let url = self.api(&format!("/rooms/{}/members?membership=join", enc(&room_id)));
            return Some(self.req("GET", url, None, Kind::Members { room: room_id }));
        }
        let mut members = room.joined_members();
        if !members.contains(&session.user_id) {
            members.push(session.user_id.clone());
        }
        let (rot_ms, rot_msgs) = (room.s.rot_ms.max(60_000), room.s.rot_msgs.max(1));
        let crypto = self.crypto.as_mut()?;
        for u in &members {
            crypto.track(u);
        }
        let stale: Vec<String> = members.iter().filter(|u| crypto.needs_query(u, now)).cloned().collect();
        if !stale.is_empty() {
            return Some(self.keys_query(stale, now));
        }
        crypto.ensure_outbound(&room_id, &session.user_id, &members, rot_ms, rot_msgs, now);
        let session_id = crypto.outbound_session_id(&room_id)?;
        let targets = crypto.unshared_targets(&room_id, &members, &session.user_id, &session.device_id);
        let claim_failed = &self.claim_failed;
        let need_claim: Vec<&Target> = targets
            .iter()
            .filter(|t| !crypto.has_olm_session(&t.curve))
            .filter(|t| {
                claim_failed
                    .get(&(t.user.clone(), t.device.clone()))
                    .map(|at| now.saturating_sub(*at) > CLAIM_RETRY_MS)
                    .unwrap_or(true)
            })
            .collect();
        if !need_claim.is_empty() {
            let mut map = serde_json::Map::new();
            let mut asked = Vec::new();
            for t in need_claim {
                let user = map.entry(t.user.clone()).or_insert_with(|| json!({}));
                if let Some(u) = user.as_object_mut() {
                    u.insert(t.device.clone(), json!("signed_curve25519"));
                }
                asked.push((t.user.clone(), t.device.clone()));
            }
            let url = self.api("/keys/claim");
            return Some(self.req("POST", url, Some(json!({ "one_time_keys": map, "timeout": 10_000 })), Kind::KeysClaim(asked)));
        }
        let ready: Vec<Target> = targets.into_iter().filter(|t| crypto.has_olm_session(&t.curve)).take(SHARE_BATCH).collect();
        if !ready.is_empty() {
            let key_content = crypto.room_key_content(&room_id)?;
            let mut messages = serde_json::Map::new();
            let mut sent = Vec::new();
            for t in &ready {
                let Some(c) = crypto.encrypt_olm(&session.user_id, &session.device_id, t, "m.room_key", key_content.clone()) else {
                    continue;
                };
                let user = messages.entry(t.user.clone()).or_insert_with(|| json!({}));
                if let Some(u) = user.as_object_mut() {
                    u.insert(t.device.clone(), c);
                }
                sent.push((t.user.clone(), t.device.clone(), t.curve.clone()));
            }
            self.store_dirty = true;
            let share_txn = self.next_txn(now);
            let url = self.api(&format!("/sendToDevice/m.room.encrypted/{}", enc(&share_txn)));
            return Some(self.req(
                "PUT",
                url,
                Some(json!({ "messages": messages })),
                Kind::ShareKeys { room: room_id, session_id, targets: sent },
            ));
        }
        let Some(encrypted) = crypto.encrypt_room(&room_id, &session.device_id, "m.room.message", content) else {
            self.fail_front("The message was not sent: it could not be encrypted.");
            return None;
        };
        self.store_dirty = true;
        let url = self.api(&format!("/rooms/{}/send/m.room.encrypted/{}", enc(&room_id), enc(&txn)));
        Some(self.req("PUT", url, Some(encrypted), Kind::Send { room: room_id, txn }))
    }

    // ------------------------------------------------------------------ responses

    pub fn on_response(&mut self, id: u32, status: i32, body: &[u8], now: u64) {
        self.touch();
        if self.sync_inflight == Some(id) {
            self.sync_inflight = None;
            if self.sync_discard {
                self.sync_discard = false;
                return;
            }
            self.on_sync(id, status, body, now);
            return;
        }
        let Some(req) = self.inflight.take_if(|r| r.id == id) else { return };
        self.on_lane1(req, status, body, now);
    }

    fn force_logout(&mut self) {
        self.reset_session();
        self.set_error("You were signed out by the server. Please sign in again.");
    }

    fn on_sync(&mut self, id: u32, status: i32, body: &[u8], now: u64) {
        if status == 200 {
            match serde_json::from_slice::<SyncResponse>(body) {
                Ok(resp) if !resp.next_batch.is_empty() => {
                    self.sync_fail = 0;
                    if self.error_is_net {
                        self.error = None;
                        self.error_is_net = false;
                    }
                    self.handle_sync(resp, id, now);
                    return;
                }
                _ => {}
            }
        } else if status == 401 {
            let e: ErrorBody = serde_json::from_slice(body).unwrap_or_default();
            if e.errcode.as_deref() == Some("M_UNKNOWN_TOKEN") {
                self.force_logout();
                return;
            }
        }
        self.sync_fail += 1;
        let delay = 1000u64 << self.sync_fail.min(5);
        self.sync_not_before = now + delay.min(30_000);
        if self.sync_fail >= 2 && self.error.is_none() {
            self.error = Some(NET_ERROR.into());
            self.error_is_net = true;
        }
    }

    fn on_lane1(&mut self, mut req: Req, status: i32, body: &[u8], now: u64) {
        if matches!(req.kind, Kind::Ignore) {
            return;
        }
        if (200..300).contains(&status) {
            if self.error_is_net {
                self.error = None;
                self.error_is_net = false;
            }
            self.on_success(req.kind, body, now);
            return;
        }
        let err: ErrorBody = if status == 0 { ErrorBody::default() } else { serde_json::from_slice(body).unwrap_or_default() };
        let pre_login = matches!(req.kind, Kind::Login | Kind::WellKnown);
        if status == 401 && !pre_login && err.errcode.as_deref() == Some("M_UNKNOWN_TOKEN") {
            self.force_logout();
            return;
        }
        let transient = status == 0 || status == 429 || status >= 500;
        let max_attempts = match req.kind {
            Kind::WellKnown => 1,
            Kind::Login | Kind::Receipt => 2,
            _ => 4,
        };
        if transient && req.attempts + 1 < max_attempts {
            req.attempts += 1;
            let delay = err.retry_after_ms.unwrap_or(500u64 << req.attempts).min(20_000);
            req.not_before = now + delay;
            self.retry = Some(req);
            if self.error.is_none() && !pre_login {
                self.error = Some(NET_ERROR.into());
                self.error_is_net = true;
            }
            return;
        }
        let detail = if status == 0 {
            clip(&String::from_utf8_lossy(body), 80)
        } else {
            clip(err.error.as_deref().unwrap_or("the server refused"), 120)
        };
        self.on_failure(req.kind, status, &err, &detail, now);
    }

    fn on_failure(&mut self, kind: Kind, status: i32, err: &ErrorBody, detail: &str, now: u64) {
        match kind {
            Kind::WellKnown => self.queue_login(),
            Kind::Login => {
                let base = self.login.take().map(|l| l.base).unwrap_or_default();
                self.state = State::LoggedOut;
                let text = match (status, err.errcode.as_deref()) {
                    (0, _) => format!("Could not reach {base} ({detail})."),
                    (403, _) => "Wrong username or password.".to_string(),
                    (429, _) => "Too many sign-in attempts. Wait a little and try again.".to_string(),
                    (404, _) | (405, _) => format!("{base} does not look like a Matrix server."),
                    _ => format!("Sign-in failed: {detail}"),
                };
                self.set_error(&text);
            }
            Kind::KeysUpload => self.upload_not_before = now + 60_000,
            Kind::KeysQuery(_) => {}
            Kind::KeysClaim(asked) => {
                for pair in asked {
                    self.claim_failed.insert(pair, now);
                }
            }
            Kind::ShareKeys { .. } => self.fail_front("The message was not sent: could not share the encryption key."),
            Kind::Verification => self.verify_failed(),
            Kind::Send { room, txn } => {
                if self.outbox.front().map(|o| o.txn == txn && o.room == room).unwrap_or(false) {
                    self.fail_front(&format!("The message was not sent ({detail})."));
                }
            }
            Kind::Messages { room, .. } => {
                if let Some(r) = self.rooms.get_mut(&room) {
                    r.loading = false;
                }
                self.set_error(&format!("Could not load messages ({detail})."));
            }
            Kind::Members { .. } => self.fail_front(&format!("The message was not sent: could not load the member list ({detail}).")),
            Kind::Join { .. } => self.set_error(&format!("Could not join ({detail}).")),
            Kind::Leave { .. } => self.set_error(&format!("Could not decline ({detail}).")),
            Kind::Receipt | Kind::Ignore => {}
        }
    }

    fn on_success(&mut self, kind: Kind, body: &[u8], now: u64) {
        match kind {
            Kind::WellKnown => {
                let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                let base = v.get("m.homeserver").and_then(|h| str_of(h, "base_url")).map(|s| s.trim().trim_end_matches('/').to_string());
                if let (Some(base), Some(l)) = (base, self.login.as_mut()) {
                    if base.starts_with("https://") || base.starts_with("http://") {
                        l.base = base;
                    }
                }
                self.queue_login();
            }
            Kind::Login => {
                let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                let Some(l) = self.login.take() else { return };
                let (Some(user), Some(token), Some(device)) = (str_of(&v, "user_id"), str_of(&v, "access_token"), str_of(&v, "device_id")) else {
                    self.state = State::LoggedOut;
                    self.set_error("Sign-in failed: the server's answer was incomplete.");
                    return;
                };
                self.session = Some(SessionInfo {
                    homeserver: l.base,
                    user_id: user.to_string(),
                    device_id: device.to_string(),
                    access_token: token.to_string(),
                });
                let mut crypto = Crypto::create();
                crypto.track(user);
                self.crypto = Some(crypto);
                self.state = State::Syncing;
                self.store_dirty = true;
            }
            Kind::KeysUpload => {
                let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                if let Some(c) = self.crypto.as_mut() {
                    c.upload_done(&v);
                }
                self.ignore_counts_for = self.sync_inflight;
                self.store_dirty = true;
            }
            Kind::KeysQuery(users) => {
                let Ok(resp) = serde_json::from_slice::<KeysQueryResponse>(body) else { return };
                let Some(session) = self.session.clone() else { return };
                if let Some(c) = self.crypto.as_mut() {
                    c.apply_query(&resp, &users, &session.user_id, &session.device_id);
                }
                self.store_dirty = true;
            }
            Kind::KeysClaim(asked) => {
                let resp: KeysClaimResponse = serde_json::from_slice(body).unwrap_or_default();
                let done = self.crypto.as_mut().map(|c| c.apply_claim(&resp, now)).unwrap_or_default();
                for pair in asked {
                    if !done.contains(&pair) {
                        self.claim_failed.insert(pair, now);
                    }
                }
                self.store_dirty = true;
            }
            Kind::ShareKeys { room, session_id, targets } => {
                if let Some(c) = self.crypto.as_mut() {
                    c.mark_shared(&room, &session_id, &targets);
                }
                self.store_dirty = true;
            }
            Kind::Verification | Kind::Receipt | Kind::Ignore => {}
            Kind::Send { room, txn } => {
                let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                let event_id = str_of(&v, "event_id").unwrap_or("").to_string();
                if self.outbox.front().map(|o| o.txn == txn).unwrap_or(false) {
                    self.outbox.pop_front();
                }
                if let Some(r) = self.rooms.get_mut(&room) {
                    if !event_id.is_empty() {
                        if r.timeline.iter().any(|m| m.id == event_id) {
                            r.timeline.retain(|m| m.id != txn);
                        } else if let Some(m) = r.timeline.iter_mut().find(|m| m.id == txn) {
                            m.id = event_id.clone();
                            m.status = "sent";
                        }
                        r.s.last_event = Some(event_id.clone());
                        r.s.read_up_to = Some(event_id);
                    }
                }
                self.store_dirty = true;
            }
            Kind::Messages { room, initial } => self.on_messages(&room, initial, body),
            Kind::Members { room } => {
                let resp: MembersResponse = serde_json::from_slice(body).unwrap_or_default();
                if let Some(r) = self.rooms.get_mut(&room) {
                    for m in r.members.values_mut() {
                        m.state = 0;
                    }
                    for ev in &resp.chunk {
                        if ev.kind != "m.room.member" {
                            continue;
                        }
                        let Some(user) = ev.state_key.as_deref() else { continue };
                        let state = match ev.content.membership.as_deref() {
                            Some("join") => 1,
                            Some("invite") => 2,
                            _ => continue,
                        };
                        let name = ev.content.displayname.clone().filter(|n| !n.trim().is_empty());
                        r.members.insert(user.to_string(), Member { name, state });
                    }
                    r.members_loaded = true;
                }
            }
            Kind::Join { room } => {
                if let Some(r) = self.rooms.get_mut(&room) {
                    r.s.invite = false;
                    r.s.inviter = None;
                    r.s.last = "You joined".into();
                    r.s.unread = 0;
                }
                self.store_dirty = true;
            }
            Kind::Leave { room } => {
                if self.open.as_deref() == Some(room.as_str()) {
                    self.open = None;
                }
                self.rooms.remove(&room);
                self.store_dirty = true;
            }
        }
    }

    fn on_messages(&mut self, room_id: &str, initial: bool, body: &[u8]) {
        let resp: MessagesResponse = serde_json::from_slice(body).unwrap_or_default();
        let me = self.me();
        let is_open = self.open.as_deref() == Some(room_id);
        let Core { rooms, crypto, .. } = self;
        let Some(room) = rooms.get_mut(room_id) else { return };
        room.loading = false;
        if !is_open {
            return;
        }
        for ev in &resp.state {
            if ev.kind != "m.room.member" {
                continue;
            }
            if let Some(user) = ev.state_key.as_deref() {
                if !room.members.contains_key(user) {
                    let name = ev.content.displayname.clone().filter(|n| !n.trim().is_empty());
                    // State 0: known by name only; real membership comes from /sync or /members.
                    room.members.insert(user.to_string(), Member { name, state: 0 });
                }
            }
        }
        let mut older: Vec<Msg> = Vec::new();
        for ev in resp.chunk.iter().rev() {
            ingest(room, &mut older, crypto.as_mut(), &me, ev, false, true);
        }
        older.retain(|m| !room.timeline.iter().any(|t| t.id == m.id));
        let existing = std::mem::take(&mut room.timeline);
        older.extend(existing);
        room.timeline = older;
        // The server returns `end` only while there is more history.
        room.prev_batch = if resp.chunk.is_empty() { None } else { resp.end };
        let _ = initial;
    }

    fn handle_sync(&mut self, resp: SyncResponse, id: u32, now: u64) {
        let Some(session) = self.session.clone() else { return };
        let me = session.user_id.clone();

        // 1. Device-to-device messages first, so room keys are there before room events.
        let had_to_device = !resp.to_device.events.is_empty();
        let mut new_keys: Vec<(String, String)> = Vec::new();
        for ev in resp.to_device.events {
            self.on_to_device(&me, ev, &mut new_keys, now);
        }

        // 2. Key bookkeeping.
        let skip_counts = self.ignore_counts_for.take() == Some(id);
        if let Some(c) = self.crypto.as_mut() {
            for u in &resp.device_lists.changed {
                c.mark_changed(u);
            }
            for u in &resp.device_lists.left {
                if u != &me {
                    c.untrack(u);
                }
            }
            if !skip_counts && c.device_keys_uploaded {
                if let Some(counts) = &resp.device_one_time_keys_count {
                    c.otk_count = Some(counts.get("signed_curve25519").copied().unwrap_or(0));
                }
                if let Some(types) = &resp.device_unused_fallback_key_types {
                    if !types.iter().any(|t| t == "signed_curve25519") {
                        c.need_fallback = true;
                    }
                }
            }
        }

        // 3. Rooms.
        let open = self.open.clone();
        let mut left_open = false;
        {
            let Core { rooms, crypto, store_dirty, .. } = self;
            for (room_id, _) in resp.rooms.leave {
                if rooms.remove(&room_id).is_some() {
                    *store_dirty = true;
                }
                if open.as_deref() == Some(room_id.as_str()) {
                    left_open = true;
                }
            }
            for (room_id, inv) in resp.rooms.invite {
                let room = rooms.entry(room_id.clone()).or_default();
                room.s.id = room_id;
                room.s.invite = true;
                let mut inviter_id = None;
                for ev in &inv.invite_state.events {
                    if ev.kind == "m.room.member" && ev.state_key.as_deref() == Some(me.as_str()) {
                        inviter_id = Some(ev.sender.clone());
                    }
                    apply_state(room, None, ev);
                }
                if let Some(inv_id) = inviter_id {
                    room.s.inviter = Some(room.name_of(&inv_id));
                }
                room.s.last = match &room.s.inviter {
                    Some(n) => format!("{n} invited you"),
                    None => "You are invited".into(),
                };
                if room.s.last_ts == 0 {
                    room.s.last_ts = now;
                }
                *store_dirty = true;
            }
            for (room_id, jr) in resp.rooms.join {
                let is_open = open.as_deref() == Some(room_id.as_str());
                let room = rooms.entry(room_id.clone()).or_default();
                room.s.id = room_id.clone();
                if room.s.invite {
                    room.s.invite = false;
                    room.s.inviter = None;
                }
                for ev in &jr.state.events {
                    apply_state(room, crypto.as_mut(), ev);
                }
                if jr.timeline.limited {
                    // A gap: what we had no longer connects to what follows.
                    if is_open {
                        room.timeline.retain(|m| m.status != "sent");
                        room.prev_batch = jr.timeline.prev_batch.clone();
                        room.trimmed = false;
                    }
                    if room.s.encrypted {
                        room.members_loaded = false;
                        if let Some(c) = crypto.as_mut() {
                            c.request_rotation(&room_id);
                        }
                    }
                }
                let mut timeline = std::mem::take(&mut room.timeline);
                for ev in &jr.timeline.events {
                    ingest(room, &mut timeline, crypto.as_mut(), &me, ev, true, is_open);
                }
                if timeline.len() > TIMELINE_LIMIT {
                    let extra = timeline.len() - TIMELINE_LIMIT;
                    timeline.drain(0..extra);
                    room.trimmed = true;
                }
                room.timeline = timeline;
                if let Some(heroes) = jr.summary.heroes {
                    room.s.heroes = heroes.into_iter().take(5).map(|u| { let n = room.name_of(&u); (u, n) }).collect();
                }
                let _ = jr.summary.joined;
                if let Some(n) = jr.unread_notifications.notification_count {
                    room.s.unread = n;
                }
                for ev in &jr.ephemeral.events {
                    if ev.kind == "m.typing" {
                        room.typing = ev.content.user_ids.clone().unwrap_or_default().into_iter().filter(|u| u != &me).take(5).collect();
                    }
                }
                *store_dirty = true;
            }
        }
        if left_open {
            self.open = None;
        }

        // 4. Messages that were waiting for one of the keys that just arrived.
        for (room_id, session_id) in new_keys {
            self.retry_decrypt(&room_id, &session_id);
        }

        if self.since.is_none() {
            self.store_dirty = true;
        }
        self.since = Some(resp.next_batch);
        self.state = State::Ready;
        if self.crypto.as_ref().map(|c| c.changed).unwrap_or(false) {
            self.store_dirty = true;
        }
        if had_to_device {
            self.store_dirty = true;
            self.hold_sync = true;
        }
    }

    fn on_to_device(&mut self, me: &str, ev: ToDeviceEvent, new_keys: &mut Vec<(String, String)>, now: u64) {
        match ev.kind.as_str() {
            "m.room.encrypted" => {
                let Some(crypto) = self.crypto.as_mut() else { return };
                let Ok((payload, sender_key)) = crypto.decrypt_to_device(me, &ev.sender, &ev.content, now) else { return };
                let kind = str_of(&payload, "type").unwrap_or("").to_string();
                let content = payload.get("content").cloned().unwrap_or(Value::Null);
                if kind == "m.room_key" {
                    if str_of(&content, "algorithm") != Some(MEGOLM_ALGO) {
                        return;
                    }
                    let (Some(room), Some(sid), Some(key)) = (str_of(&content, "room_id"), str_of(&content, "session_id"), str_of(&content, "session_key")) else { return };
                    if crypto.add_room_key(room, sid, key, &sender_key, &ev.sender) {
                        new_keys.push((room.to_string(), sid.to_string()));
                    }
                } else if kind.starts_with("m.key.verification.") {
                    self.on_verification(&kind, &ev.sender, &content, now);
                }
            }
            "m.room_key.withheld" => {
                if let (Some(c), Some(room), Some(sid)) = (self.crypto.as_mut(), str_of(&ev.content, "room_id"), str_of(&ev.content, "session_id")) {
                    c.note_withheld(room, sid, str_of(&ev.content, "code").unwrap_or("m.unavailable"));
                }
            }
            k if k.starts_with("m.key.verification.") => {
                let kind = ev.kind.clone();
                self.on_verification(&kind, &ev.sender, &ev.content, now);
            }
            _ => {}
        }
    }

    /// A room key arrived: try again on everything that was waiting for it.
    fn retry_decrypt(&mut self, room_id: &str, session_id: &str) {
        let me = self.me();
        let Core { rooms, crypto, .. } = self;
        let Some(room) = rooms.get_mut(room_id) else { return };
        let mut timeline = std::mem::take(&mut room.timeline);
        let mut edits: Vec<(String, String, &'static str, String)> = Vec::new();
        let mut remove: Vec<String> = Vec::new();
        for m in timeline.iter_mut() {
            let Some(e) = &m.enc else { continue };
            if e.session_id != session_id {
                continue;
            }
            match decrypt_event(crypto.as_mut(), room_id, &m.sender, &e.session_id, &e.ciphertext) {
                Ok((kind, content)) => {
                    let is_edit = content.relates_to.as_ref().and_then(|r| r.rel_type.as_deref()) == Some("m.replace");
                    if is_edit {
                        let target = content.relates_to.as_ref().and_then(|r| r.event_id.clone()).unwrap_or_default();
                        let replacement = Content {
                            msgtype: content.new_content.as_ref().and_then(|n| n.msgtype.clone()).or(content.msgtype.clone()),
                            body: content.new_content.as_ref().and_then(|n| n.body.clone()),
                            ..Default::default()
                        };
                        if let Some((k, body)) = render_message("m.room.message", &replacement) {
                            edits.push((target, m.sender.clone(), k, body));
                        }
                        remove.push(m.id.clone());
                    } else if let Some((k, body)) = render_message(&kind, &content) {
                        m.kind = k;
                        m.body = body;
                        m.enc = None;
                    } else {
                        remove.push(m.id.clone());
                    }
                }
                Err(reason) => m.body = reason,
            }
        }
        timeline.retain(|m| !remove.contains(&m.id));
        for (target, sender, k, body) in edits {
            if let Some(m) = timeline.iter_mut().find(|m| m.id == target && m.sender == sender) {
                m.kind = k;
                m.body = body;
            }
        }
        room.timeline = timeline;
        if let Some((e, sender)) = room.pending_preview.take() {
            let mut done = false;
            if e.session_id == session_id {
                if let Ok((kind, content)) = decrypt_event(crypto.as_mut(), room_id, &sender, &e.session_id, &e.ciphertext) {
                    if let Some((k, body)) = render_message(&kind, &content) {
                        room.s.last = preview(room, &me, &sender, k, &body);
                    }
                    done = true;
                }
            }
            if !done {
                room.pending_preview = Some((e, sender));
            }
        }
    }

    // ------------------------------------------------------------------ output

    pub fn snapshot(&self) -> String {
        let me = self.me();
        let state = match self.state {
            State::LoggedOut => "logged_out",
            State::LoggingIn => "logging_in",
            State::Syncing => "syncing",
            State::Ready => "ready",
        };
        let mut rooms: Vec<&Room> = self.rooms.values().collect();
        rooms.sort_by(|a, b| b.s.invite.cmp(&a.s.invite).then(b.s.last_ts.cmp(&a.s.last_ts)).then(a.s.id.cmp(&b.s.id)));
        let rooms: Vec<Value> = rooms
            .iter()
            .map(|r| {
                json!({ "id": r.s.id, "name": r.display_name(&me), "last": r.s.last, "last_ts": r.s.last_ts,
                        "unread": r.s.unread, "encrypted": r.s.encrypted, "invite": r.s.invite, "inviter": r.s.inviter })
            })
            .collect();
        let open_room = self.open.as_ref().and_then(|id| self.rooms.get(id)).map(|r| {
            let messages: Vec<Value> = r
                .timeline
                .iter()
                .map(|m| {
                    json!({ "id": m.id, "sender": m.sender, "sender_name": r.name_of(&m.sender), "mine": m.sender == me,
                            "ts": m.ts, "kind": m.kind, "body": m.body, "status": m.status })
                })
                .collect();
            let typing: Vec<String> = r.typing.iter().map(|u| r.name_of(u)).collect();
            json!({ "id": r.s.id, "name": r.display_name(&me), "encrypted": r.s.encrypted,
                    "can_load_older": r.prev_batch.is_some() && !r.trimmed && r.timeline.len() < TIMELINE_LIMIT,
                    "loading_older": r.loading, "typing": typing, "messages": messages })
        });
        let session = self.session.as_ref();
        json!({
            "state": state,
            "error": self.error,
            "user_id": session.map(|s| s.user_id.as_str()),
            "device_id": session.map(|s| s.device_id.as_str()),
            "homeserver": session.map(|s| s.homeserver.as_str()),
            "verified": self.crypto.as_ref().map(|c| c.verified).unwrap_or(false),
            "rooms": rooms,
            "open_room": open_room,
            "verification": self.verif.as_ref().map(|v| v.snapshot()),
        })
        .to_string()
    }

    pub fn take_store(&mut self) -> Option<String> {
        if let Some(c) = self.crypto.as_mut() {
            if c.changed {
                self.store_dirty = true;
            }
        }
        if !self.store_dirty {
            return None;
        }
        if let Some(c) = self.crypto.as_mut() {
            c.flush();
        }
        let out = StoreOut {
            v: 1,
            session: &self.session,
            since: &self.since,
            rooms: self.rooms.values().map(|r| &r.s).collect(),
            crypto: &self.crypto,
            txn: self.txn,
        };
        let text = serde_json::to_string(&out).ok()?;
        self.store_dirty = false;
        self.hold_sync = false;
        Some(text)
    }
}
