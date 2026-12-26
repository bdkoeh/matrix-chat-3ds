//! End-to-end encryption state: this device's keys, Olm sessions with other devices,
//! Megolm room sessions, and the list of other people's devices.
//!
//! Everything here is saved inside the store JSON. vodozemac "pickles" are encrypted with
//! a fixed all-zero key: the store file itself is the secret (it also holds the access
//! token), so a second key kept next to it would add nothing.
use crate::model::{KeysClaimResponse, KeysQueryResponse};
use crate::util::{signable, str_of};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use vodozemac::megolm::{
    GroupSession, GroupSessionPickle, InboundGroupSession, InboundGroupSessionPickle,
    MegolmMessage, SessionConfig as MegolmConfig, SessionKey,
};
use vodozemac::olm::{
    Account, AccountPickle, OlmMessage, Session, SessionConfig as OlmConfig, SessionPickle,
};
use vodozemac::{Curve25519PublicKey, Ed25519PublicKey, Ed25519Signature};

const PICKLE_KEY: [u8; 32] = [0u8; 32];
pub const OLM_ALGO: &str = "m.olm.v1.curve25519-aes-sha2";
pub const MEGOLM_ALGO: &str = "m.megolm.v1.aes-sha2";
const OTK_TARGET: u64 = 50;
const MAX_OLM_SESSIONS_PER_DEVICE: usize = 4;
const MAX_WITHHELD: usize = 200;
pub const DEFAULT_ROTATION_MS: u64 = 7 * 24 * 3600 * 1000;
pub const DEFAULT_ROTATION_MSGS: u64 = 100;

#[derive(Serialize, Deserialize, Default)]
struct OlmEntry {
    pickle: String,
    created: u64,
    last_rx: u64,
    #[serde(skip)]
    live: Option<Session>,
    #[serde(skip)]
    dirty: bool,
}

impl OlmEntry {
    fn session(&mut self) -> Option<&mut Session> {
        if self.live.is_none() {
            let pickle = SessionPickle::from_encrypted(&self.pickle, &PICKLE_KEY).ok()?;
            self.live = Some(Session::from_pickle(pickle));
        }
        self.live.as_mut()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct InboundEntry {
    pickle: String,
    sender_key: String,
    /// The user whose device gave us this key; only they may send with it.
    #[serde(default)]
    sender: String,
    #[serde(skip)]
    live: Option<InboundGroupSession>,
}

impl InboundEntry {
    fn session(&mut self) -> Option<&mut InboundGroupSession> {
        if self.live.is_none() {
            let pickle = InboundGroupSessionPickle::from_encrypted(&self.pickle, &PICKLE_KEY).ok()?;
            self.live = Some(InboundGroupSession::from_pickle(pickle));
        }
        self.live.as_mut()
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Outbound {
    pickle: String,
    session_id: String,
    created: u64,
    count: u64,
    rotate: bool,
    /// user -> device id -> that device's curve25519 key, for every device the key went to.
    shared: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(skip)]
    live: Option<GroupSession>,
    #[serde(skip)]
    dirty: bool,
}

impl Outbound {
    fn session(&mut self) -> Option<&mut GroupSession> {
        if self.live.is_none() {
            let pickle = GroupSessionPickle::from_encrypted(&self.pickle, &PICKLE_KEY).ok()?;
            self.live = Some(GroupSession::from_pickle(pickle));
        }
        self.live.as_mut()
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Device {
    pub curve: String,
    pub ed: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct UserDevices {
    pub dirty: bool,
    pub devices: BTreeMap<String, Device>,
    #[serde(skip)]
    pub last_query: u64,
}

/// One device that should receive a room key.
#[derive(Clone)]
pub struct Target {
    pub user: String,
    pub device: String,
    pub curve: String,
    pub ed: String,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Crypto {
    account_pickle: String,
    pub device_keys_uploaded: bool,
    pub otk_count: Option<u64>,
    pub need_fallback: bool,
    olm: BTreeMap<String, Vec<OlmEntry>>,
    inbound: BTreeMap<String, BTreeMap<String, InboundEntry>>,
    outbound: BTreeMap<String, Outbound>,
    pub users: BTreeMap<String, UserDevices>,
    withheld: BTreeMap<String, String>,
    /// The account's cross-signing master key as the server reports it.
    pub master_key: Option<String>,
    /// The master key this device has checked by emoji verification.
    pub trusted_master: Option<String>,
    pub verified: bool,
    #[serde(skip)]
    account: Option<Account>,
    #[serde(skip)]
    account_dirty: bool,
    /// Set whenever something that must be saved has changed.
    #[serde(skip)]
    pub changed: bool,
}

fn verify_ed(key_b64: &str, message: &str, sig_b64: &str) -> bool {
    let Ok(key) = Ed25519PublicKey::from_base64(key_b64) else { return false };
    let Ok(sig) = Ed25519Signature::from_base64(sig_b64) else { return false };
    key.verify(message.as_bytes(), &sig).is_ok()
}

/// Checks `obj.signatures[user]["ed25519:<key_name>"]` against the given public key.
pub fn verify_signed(obj: &Value, user: &str, key_name: &str, ed_b64: &str) -> bool {
    let sig = obj
        .get("signatures")
        .and_then(|s| s.get(user))
        .and_then(|s| s.get(format!("ed25519:{key_name}")))
        .and_then(Value::as_str);
    match sig {
        Some(sig) => verify_ed(ed_b64, &signable(obj), sig),
        None => false,
    }
}

impl Crypto {
    pub fn create() -> Crypto {
        let mut account = Account::new();
        account.generate_fallback_key();
        Crypto {
            account: Some(account),
            account_dirty: true,
            need_fallback: true,
            changed: true,
            ..Default::default()
        }
    }

    /// Call after reading from the store.
    pub fn load(&mut self) -> Result<(), String> {
        let pickle = AccountPickle::from_encrypted(&self.account_pickle, &PICKLE_KEY)
            .map_err(|e| e.to_string())?;
        self.account = Some(Account::from_pickle(pickle));
        Ok(())
    }

    /// Brings the saved (pickled) form up to date before the store is written.
    pub fn flush(&mut self) {
        if self.account_dirty {
            if let Some(a) = &self.account {
                self.account_pickle = a.pickle().encrypt(&PICKLE_KEY);
            }
            self.account_dirty = false;
        }
        for list in self.olm.values_mut() {
            for e in list.iter_mut() {
                if e.dirty {
                    if let Some(s) = &e.live {
                        e.pickle = s.pickle().encrypt(&PICKLE_KEY);
                    }
                    e.dirty = false;
                }
            }
        }
        for o in self.outbound.values_mut() {
            if o.dirty {
                if let Some(s) = &o.live {
                    o.pickle = s.pickle().encrypt(&PICKLE_KEY);
                }
                o.dirty = false;
            }
        }
        self.changed = false;
    }

    pub fn curve_key(&self) -> String {
        self.account.as_ref().map(|a| a.curve25519_key().to_base64()).unwrap_or_default()
    }

    pub fn ed_key(&self) -> String {
        self.account.as_ref().map(|a| a.ed25519_key().to_base64()).unwrap_or_default()
    }

    fn sign_json(&self, obj: &mut Value, user: &str, device: &str) {
        let Some(account) = &self.account else { return };
        let sig = account.sign(signable(obj)).to_base64();
        if let Some(map) = obj.as_object_mut() {
            map.insert("signatures".into(), json!({ user: { format!("ed25519:{device}"): sig } }));
        }
    }

    // ----- key upload -----

    pub fn wants_upload(&self) -> bool {
        if !self.device_keys_uploaded || self.need_fallback {
            return true;
        }
        match self.otk_count {
            Some(n) => n < OTK_TARGET / 2,
            None => false,
        }
    }

    /// Body for `/keys/upload`, or None when there is nothing to upload.
    pub fn upload_body(&mut self, user: &str, device: &str) -> Option<Value> {
        let mut body = serde_json::Map::new();
        if !self.device_keys_uploaded {
            let mut dk = json!({
                "user_id": user,
                "device_id": device,
                "algorithms": [OLM_ALGO, MEGOLM_ALGO],
                "keys": {
                    format!("curve25519:{device}"): self.curve_key(),
                    format!("ed25519:{device}"): self.ed_key(),
                },
            });
            self.sign_json(&mut dk, user, device);
            body.insert("device_keys".into(), dk);
        }
        let low = match self.otk_count {
            Some(n) => n < OTK_TARGET / 2,
            None => !self.device_keys_uploaded,
        };
        let account = self.account.as_mut()?;
        if low && account.one_time_keys().is_empty() {
            let have = self.otk_count.unwrap_or(0);
            let want = OTK_TARGET.saturating_sub(have) as usize;
            account.generate_one_time_keys(want.min(account.max_number_of_one_time_keys()));
            self.account_dirty = true;
            self.changed = true;
        }
        if self.need_fallback && account.fallback_key().is_empty() {
            account.generate_fallback_key();
            self.account_dirty = true;
            self.changed = true;
        }
        let otks = account.one_time_keys();
        let fallback = if self.need_fallback { account.fallback_key() } else { Default::default() };
        if !otks.is_empty() {
            let mut map = serde_json::Map::new();
            for (id, key) in otks {
                let mut k = json!({ "key": key.to_base64() });
                self.sign_json(&mut k, user, device);
                map.insert(format!("signed_curve25519:{}", id.to_base64()), k);
            }
            body.insert("one_time_keys".into(), Value::Object(map));
        }
        if !fallback.is_empty() {
            let mut map = serde_json::Map::new();
            for (id, key) in fallback {
                let mut k = json!({ "key": key.to_base64(), "fallback": true });
                self.sign_json(&mut k, user, device);
                map.insert(format!("signed_curve25519:{}", id.to_base64()), k);
            }
            body.insert("fallback_keys".into(), Value::Object(map));
        }
        if body.is_empty() {
            // Nothing to send after all (e.g. the count was low but keys cannot be made).
            self.need_fallback = false;
            return None;
        }
        Some(Value::Object(body))
    }

    pub fn upload_done(&mut self, response: &Value) {
        if let Some(a) = self.account.as_mut() {
            a.mark_keys_as_published();
        }
        self.device_keys_uploaded = true;
        self.need_fallback = false;
        self.otk_count = Some(
            response
                .get("one_time_key_counts")
                .and_then(|c| c.get("signed_curve25519"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        self.account_dirty = true;
        self.changed = true;
    }

    // ----- Olm (device to device) -----

    pub fn has_olm_session(&self, curve: &str) -> bool {
        self.olm.get(curve).map(|l| !l.is_empty()).unwrap_or(false)
    }

    fn push_olm(&mut self, curve: &str, session: Session, now: u64, received: bool) {
        let list = self.olm.entry(curve.to_string()).or_default();
        list.push(OlmEntry {
            pickle: String::new(),
            created: now,
            last_rx: if received { now } else { 0 },
            live: Some(session),
            dirty: true,
        });
        while list.len() > MAX_OLM_SESSIONS_PER_DEVICE {
            list.remove(0);
        }
        self.changed = true;
    }

    /// Decrypts an Olm `m.room.encrypted` to-device event and checks the payload is really
    /// meant for this device and from the claimed sender. Returns the decrypted payload
    /// and the sender's curve25519 key.
    pub fn decrypt_to_device(
        &mut self,
        me: &str,
        sender: &str,
        content: &Value,
        now: u64,
    ) -> Result<(Value, String), String> {
        if str_of(content, "algorithm") != Some(OLM_ALGO) {
            return Err("unsupported algorithm".into());
        }
        let sender_key = str_of(content, "sender_key").ok_or("no sender_key")?.to_string();
        let my_curve = self.curve_key();
        let part = content
            .get("ciphertext")
            .and_then(|c| c.get(&my_curve))
            .ok_or("not encrypted for this device")?;
        let mtype = part.get("type").and_then(Value::as_u64).ok_or("no message type")? as usize;
        let body = str_of(part, "body").ok_or("no body")?;
        let bytes = vodozemac::base64_decode(body).map_err(|e| e.to_string())?;
        let message = OlmMessage::from_parts(mtype, &bytes).map_err(|e| e.to_string())?;

        let mut plaintext: Option<Vec<u8>> = None;
        let mut matched_prekey_session = false;
        if let Some(list) = self.olm.get_mut(&sender_key) {
            for entry in list.iter_mut() {
                let Some(session) = entry.session() else { continue };
                if let OlmMessage::PreKey(pre) = &message {
                    if pre.session_id() != session.session_id() {
                        continue;
                    }
                    matched_prekey_session = true;
                }
                if let Ok(p) = session.decrypt(&message) {
                    entry.dirty = true;
                    entry.last_rx = now;
                    plaintext = Some(p);
                    break;
                }
            }
        }
        if plaintext.is_some() {
            self.changed = true;
        }
        if plaintext.is_none() {
            match &message {
                OlmMessage::PreKey(pre) if !matched_prekey_session => {
                    let their = Curve25519PublicKey::from_base64(&sender_key).map_err(|e| e.to_string())?;
                    let account = self.account.as_mut().ok_or("no account")?;
                    let result = account.create_inbound_session(their, pre).map_err(|e| e.to_string())?;
                    self.account_dirty = true;
                    self.push_olm(&sender_key, result.session, now, true);
                    plaintext = Some(result.plaintext);
                }
                _ => return Err("no Olm session could decrypt this".into()),
            }
        }
        let plaintext = plaintext.ok_or("decryption failed")?;
        let payload: Value = serde_json::from_slice(&plaintext).map_err(|e| e.to_string())?;

        if str_of(&payload, "sender") != Some(sender) {
            return Err("payload sender mismatch".into());
        }
        if str_of(&payload, "recipient") != Some(me) {
            return Err("payload recipient mismatch".into());
        }
        let my_ed = self.ed_key();
        if payload.get("recipient_keys").and_then(|k| str_of(k, "ed25519")) != Some(my_ed.as_str()) {
            return Err("payload recipient key mismatch".into());
        }
        let claimed_ed = payload
            .get("keys")
            .and_then(|k| str_of(k, "ed25519"))
            .ok_or("payload has no sender key")?;
        // If we know the sending device, its signing key must be the one it claims.
        if let Some(user) = self.users.get(sender) {
            if let Some(dev) = user.devices.values().find(|d| d.curve == sender_key) {
                if dev.ed != claimed_ed {
                    return Err("payload sender key does not match the known device".into());
                }
            }
        }
        Ok((payload, sender_key))
    }

    /// Opens an Olm session towards a device using a one-time key it published.
    fn create_outbound_olm(&mut self, curve: &str, otk: &str, now: u64) -> Result<(), String> {
        let identity = Curve25519PublicKey::from_base64(curve).map_err(|e| e.to_string())?;
        let otk = Curve25519PublicKey::from_base64(otk).map_err(|e| e.to_string())?;
        let account = self.account.as_ref().ok_or("no account")?;
        let session = account.create_outbound_session(OlmConfig::version_1(), identity, otk);
        self.push_olm(curve, session, now, false);
        Ok(())
    }

    /// Handles a `/keys/claim` response: verifies each one-time key's signature and opens
    /// sessions. Returns the (user, device) pairs that now have a session.
    pub fn apply_claim(&mut self, resp: &KeysClaimResponse, now: u64) -> BTreeSet<(String, String)> {
        let mut done = BTreeSet::new();
        for (user, devices) in &resp.one_time_keys {
            for (device_id, keys) in devices {
                let Some(dev) = self.users.get(user).and_then(|u| u.devices.get(device_id)).cloned() else {
                    continue;
                };
                for (key_id, obj) in keys {
                    if !key_id.starts_with("signed_curve25519:") {
                        continue;
                    }
                    let Some(key) = str_of(obj, "key") else { continue };
                    if !verify_signed(obj, user, device_id, &dev.ed) {
                        continue;
                    }
                    if self.create_outbound_olm(&dev.curve, key, now).is_ok() {
                        done.insert((user.clone(), device_id.clone()));
                    }
                    break;
                }
            }
        }
        done
    }

    /// Encrypts one event for one device. Returns the `m.room.encrypted` to-device content.
    pub fn encrypt_olm(
        &mut self,
        me: &str,
        my_device: &str,
        target: &Target,
        event_type: &str,
        content: Value,
    ) -> Option<Value> {
        let payload = json!({
            "type": event_type,
            "content": content,
            "sender": me,
            "sender_device": my_device,
            "keys": { "ed25519": self.ed_key() },
            "recipient": target.user,
            "recipient_keys": { "ed25519": target.ed },
        });
        let my_curve = self.curve_key();
        let list = self.olm.get_mut(&target.curve)?;
        // Prefer the session the other side most recently used, as the spec recommends.
        let entry = list.iter_mut().max_by_key(|e| (e.last_rx, e.created))?;
        let session = entry.session()?;
        let message = session.encrypt(payload.to_string());
        entry.dirty = true;
        self.changed = true;
        let (mtype, bytes) = message.to_parts();
        Some(json!({
            "algorithm": OLM_ALGO,
            "sender_key": my_curve,
            "ciphertext": { target.curve.clone(): { "type": mtype, "body": vodozemac::base64_encode(bytes) } },
        }))
    }

    // ----- Megolm (rooms) -----

    /// Stores a room key received from another device. Returns true if it is new or better.
    pub fn add_room_key(&mut self, room_id: &str, session_id: &str, session_key: &str, sender_key: &str, sender: &str) -> bool {
        let Ok(key) = SessionKey::from_base64(session_key) else { return false };
        let mut session = InboundGroupSession::new(&key, MegolmConfig::version_1());
        if session.session_id() != session_id {
            return false;
        }
        let room = self.inbound.entry(room_id.to_string()).or_default();
        if let Some(existing) = room.get_mut(session_id) {
            // Keep whichever copy can read further back.
            let keep_old = match existing.session() {
                Some(old) => old.first_known_index() <= session.first_known_index(),
                None => false,
            };
            if keep_old {
                return false;
            }
        }
        let pickle = session.pickle().encrypt(&PICKLE_KEY);
        let _ = &mut session;
        room.insert(
            session_id.to_string(),
            InboundEntry { pickle, sender_key: sender_key.to_string(), sender: sender.to_string(), live: Some(session) },
        );
        self.withheld.remove(&format!("{room_id}|{session_id}"));
        self.changed = true;
        true
    }

    pub fn note_withheld(&mut self, room_id: &str, session_id: &str, code: &str) {
        if self.withheld.len() >= MAX_WITHHELD {
            if let Some(first) = self.withheld.keys().next().cloned() {
                self.withheld.remove(&first);
            }
        }
        self.withheld.insert(format!("{room_id}|{session_id}"), code.to_string());
        self.changed = true;
    }

    /// Decrypts a room event's ciphertext. The error text is shown to the user.
    pub fn decrypt_room(&mut self, room_id: &str, session_id: &str, ciphertext: &str, event_sender: &str) -> Result<Vec<u8>, String> {
        let withheld = self.withheld.get(&format!("{room_id}|{session_id}")).cloned();
        let entry = self.inbound.get_mut(room_id).and_then(|r| r.get_mut(session_id));
        let Some(entry) = entry else {
            return Err(match withheld.as_deref() {
                Some("m.unverified") => "Unable to decrypt: the sender only shares keys with verified devices".into(),
                Some("m.blacklisted") => "Unable to decrypt: the sender has blocked this device".into(),
                Some("m.no_olm") => "Unable to decrypt: the sender could not reach this device securely".into(),
                Some(_) => "Unable to decrypt: the sender did not share the key with this device".into(),
                None => "Unable to decrypt: waiting for the key".into(),
            });
        };
        if !entry.sender.is_empty() && entry.sender != event_sender {
            return Err("Unable to decrypt: the key belongs to a different sender".into());
        }
        let session = entry.session().ok_or("Unable to decrypt: stored key is damaged")?;
        let message = MegolmMessage::from_base64(ciphertext).map_err(|_| "Unable to decrypt: malformed message")?;
        match session.decrypt(&message) {
            Ok(d) => Ok(d.plaintext),
            Err(vodozemac::megolm::DecryptionError::UnknownMessageIndex(..)) => {
                Err("Unable to decrypt: sent before this device got the key".into())
            }
            Err(_) => Err("Unable to decrypt: the message is damaged".into()),
        }
    }

    /// Makes sure the room has a usable outbound session, replacing it when it is old,
    /// used up, or was shared with someone (or some device) no longer in the room.
    pub fn ensure_outbound(&mut self, room_id: &str, me: &str, members: &[String], rot_ms: u64, rot_msgs: u64, now: u64) {
        let mut replace = true;
        if let Some(o) = self.outbound.get(room_id) {
            replace = o.rotate
                || o.count >= rot_msgs
                || now.saturating_sub(o.created) >= rot_ms
                || o.shared.iter().any(|(user, devices)| {
                    if !members.iter().any(|m| m == user) {
                        return true;
                    }
                    let known = self.users.get(user);
                    devices.iter().any(|(id, curve)| {
                        known.and_then(|k| k.devices.get(id)).map(|d| &d.curve != curve).unwrap_or(true)
                    })
                });
        }
        if !replace {
            return;
        }
        let session = GroupSession::new(MegolmConfig::version_1());
        let session_id = session.session_id();
        let key = session.session_key().to_base64();
        let my_curve = self.curve_key();
        self.add_room_key(room_id, &session_id, &key, &my_curve, me);
        self.outbound.insert(
            room_id.to_string(),
            Outbound {
                pickle: String::new(),
                session_id,
                created: now,
                count: 0,
                rotate: false,
                shared: BTreeMap::new(),
                live: Some(session),
                dirty: true,
            },
        );
        self.changed = true;
    }

    pub fn request_rotation(&mut self, room_id: &str) {
        if let Some(o) = self.outbound.get_mut(room_id) {
            if !o.rotate {
                o.rotate = true;
                self.changed = true;
            }
        }
    }

    pub fn outbound_session_id(&self, room_id: &str) -> Option<String> {
        self.outbound.get(room_id).map(|o| o.session_id.clone())
    }

    /// Devices of the given members that have not yet been sent the current room key.
    pub fn unshared_targets(&self, room_id: &str, members: &[String], me: &str, my_device: &str) -> Vec<Target> {
        let mut out = Vec::new();
        let Some(o) = self.outbound.get(room_id) else { return out };
        for user in members {
            let Some(known) = self.users.get(user) else { continue };
            for (id, dev) in &known.devices {
                if user == me && id == my_device {
                    continue;
                }
                if o.shared.get(user).and_then(|d| d.get(id)).is_some() {
                    continue;
                }
                out.push(Target { user: user.clone(), device: id.clone(), curve: dev.curve.clone(), ed: dev.ed.clone() });
            }
        }
        out
    }

    /// The `m.room_key` content that hands the current outbound session to a device.
    pub fn room_key_content(&mut self, room_id: &str) -> Option<Value> {
        let o = self.outbound.get_mut(room_id)?;
        let session_id = o.session_id.clone();
        let session = o.session()?;
        Some(json!({
            "algorithm": MEGOLM_ALGO,
            "room_id": room_id,
            "session_id": session_id,
            "session_key": session.session_key().to_base64(),
            "chain_index": session.message_index(),
        }))
    }

    pub fn mark_shared(&mut self, room_id: &str, session_id: &str, targets: &[(String, String, String)]) {
        let Some(o) = self.outbound.get_mut(room_id) else { return };
        if o.session_id != session_id {
            return;
        }
        for (user, device, curve) in targets {
            o.shared.entry(user.clone()).or_default().insert(device.clone(), curve.clone());
        }
        self.changed = true;
    }

    /// Encrypts a room event. Returns the `m.room.encrypted` content.
    pub fn encrypt_room(&mut self, room_id: &str, my_device: &str, event_type: &str, content: Value) -> Option<Value> {
        let my_curve = self.curve_key();
        let o = self.outbound.get_mut(room_id)?;
        let session_id = o.session_id.clone();
        let session = o.session()?;
        let payload = json!({ "type": event_type, "content": content, "room_id": room_id });
        let message = session.encrypt(payload.to_string());
        o.count += 1;
        o.dirty = true;
        self.changed = true;
        Some(json!({
            "algorithm": MEGOLM_ALGO,
            "sender_key": my_curve,
            "ciphertext": message.to_base64(),
            "session_id": session_id,
            "device_id": my_device,
        }))
    }

    // ----- other people's devices -----

    pub fn track(&mut self, user: &str) {
        if !self.users.contains_key(user) {
            self.users.insert(user.to_string(), UserDevices { dirty: true, ..Default::default() });
            self.changed = true;
        }
    }

    pub fn mark_changed(&mut self, user: &str) {
        if let Some(u) = self.users.get_mut(user) {
            u.dirty = true;
            u.last_query = 0;
            self.changed = true;
        }
    }

    pub fn untrack(&mut self, user: &str) {
        if self.users.remove(user).is_some() {
            self.changed = true;
        }
    }

    pub fn needs_query(&self, user: &str, now: u64) -> bool {
        match self.users.get(user) {
            Some(u) => u.dirty && (u.last_query == 0 || now.saturating_sub(u.last_query) > 60_000),
            None => false,
        }
    }

    pub fn note_query_sent(&mut self, users: &[String], now: u64) {
        for user in users {
            if let Some(u) = self.users.get_mut(user) {
                u.last_query = now.max(1);
            }
        }
    }

    /// Handles a `/keys/query` response. Each device must carry a valid signature made
    /// with its own signing key, and a device may never change its signing key.
    pub fn apply_query(&mut self, resp: &KeysQueryResponse, asked: &[String], me: &str, my_device: &str) {
        for (user, devices) in &resp.device_keys {
            if !asked.iter().any(|a| a == user) {
                continue;
            }
            let Some(entry) = self.users.get_mut(user) else { continue };
            let mut fresh = BTreeMap::new();
            for (device_id, obj) in devices {
                if str_of(obj, "user_id") != Some(user) || str_of(obj, "device_id") != Some(device_id) {
                    continue;
                }
                let keys = obj.get("keys");
                let ed = keys.and_then(|k| str_of(k, &format!("ed25519:{device_id}")));
                let curve = keys.and_then(|k| str_of(k, &format!("curve25519:{device_id}")));
                let (Some(ed), Some(curve)) = (ed, curve) else { continue };
                if !verify_signed(obj, user, device_id, ed) {
                    continue;
                }
                if let Some(old) = entry.devices.get(device_id) {
                    if old.ed != ed {
                        continue;
                    }
                }
                let name = obj
                    .get("unsigned")
                    .and_then(|u| str_of(u, "device_display_name"))
                    .map(|s| crate::util::clip(s, 40));
                fresh.insert(device_id.clone(), Device { curve: curve.to_string(), ed: ed.to_string(), name });
            }
            entry.devices = fresh;
            entry.dirty = false;
            self.changed = true;
        }
        if asked.iter().any(|a| a == me) && resp.device_keys.contains_key(me) {
            self.update_cross_signing(resp, me, my_device);
        }
    }

    /// Works out whether this device counts as verified: its key must be signed by the
    /// account's self-signing key, which must be signed by the master key that this
    /// device checked during an emoji verification.
    fn update_cross_signing(&mut self, resp: &KeysQueryResponse, me: &str, my_device: &str) {
        let key_of = |obj: &Value| -> Option<String> {
            obj.get("keys")?.as_object()?.iter().find_map(|(id, v)| {
                let name = id.strip_prefix("ed25519:")?;
                let key = v.as_str()?;
                (name == key).then(|| key.to_string())
            })
        };
        let master = resp.master_keys.get(me).and_then(|m| {
            (str_of(m, "user_id") == Some(me)).then(|| key_of(m)).flatten()
        });
        let mut verified = false;
        if let (Some(master), Some(trusted)) = (&master, &self.trusted_master) {
            if master == trusted {
                if let Some(ssk_obj) = resp.self_signing_keys.get(me) {
                    if let Some(ssk) = key_of(ssk_obj) {
                        let ssk_ok = str_of(ssk_obj, "user_id") == Some(me) && verify_signed(ssk_obj, me, master, master);
                        let mine = resp.device_keys.get(me).and_then(|d| d.get(my_device));
                        if let (true, Some(mine)) = (ssk_ok, mine) {
                            let is_me = mine
                                .get("keys")
                                .and_then(|k| str_of(k, &format!("ed25519:{my_device}")))
                                == Some(self.ed_key().as_str());
                            verified = is_me && verify_signed(mine, me, &ssk, &ssk);
                        }
                    }
                }
            }
        }
        if self.master_key != master || self.verified != verified {
            self.master_key = master;
            self.verified = verified;
            self.changed = true;
        }
    }

    pub fn device(&self, user: &str, device: &str) -> Option<&Device> {
        self.users.get(user).and_then(|u| u.devices.get(device))
    }
}
