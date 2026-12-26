//! Emoji (SAS) verification with another device of the same account, over to-device
//! messages. Spec: "Short Authentication String verification", method m.sas.v1.
use crate::core::Core;
use crate::emoji::EMOJI;
use crate::util::{canonical, str_of};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use vodozemac::sas::{EstablishedSas, Mac, Sas};

const TIMEOUT_MS: u64 = 10 * 60 * 1000;
const MAC_V2: &str = "hkdf-hmac-sha256.v2";
const MAC_V1: &str = "hkdf-hmac-sha256";
const KEY_AGREEMENT: &str = "curve25519-hkdf-sha256";

#[derive(PartialEq, Clone, Copy)]
enum Step {
    /// We asked our other devices and wait for one to answer.
    Requested,
    /// Another device asked; waiting for the user to accept.
    Incoming,
    /// We answered "ready" and wait for the other device to start.
    Ready,
    /// We sent "start" and wait for "accept".
    Started,
    /// We sent "accept" and wait for the other device's key.
    Accepted,
    /// We sent our key and wait for theirs.
    KeySent,
    /// Emoji are on screen.
    Emoji,
    /// The user confirmed; waiting for the other device's confirmation.
    Confirmed,
    Done,
    Cancelled,
}

pub(crate) struct Verification {
    txn: String,
    other_device: String,
    other_name: String,
    step: Step,
    started_ms: u64,
    requested_devices: Vec<String>,
    /// A "start" that arrived without a request (older clients), kept until the user accepts.
    legacy_start: Option<Value>,
    start_content: Option<Value>,
    we_started: bool,
    mac_v2: bool,
    sas: Option<Sas>,
    est: Option<EstablishedSas>,
    commitment: Option<String>,
    emoji: Vec<u8>,
    their_mac: Option<Value>,
    reason: Option<String>,
}

impl Verification {
    fn new(txn: String, step: Step, now: u64) -> Verification {
        Verification {
            txn,
            other_device: String::new(),
            other_name: "your other device".into(),
            step,
            started_ms: now,
            requested_devices: Vec::new(),
            legacy_start: None,
            start_content: None,
            we_started: false,
            mac_v2: true,
            sas: None,
            est: None,
            commitment: None,
            emoji: Vec::new(),
            their_mac: None,
            reason: None,
        }
    }

    fn active(&self) -> bool {
        !matches!(self.step, Step::Done | Step::Cancelled)
    }

    pub(crate) fn snapshot(&self) -> Value {
        let phase = match self.step {
            Step::Incoming => "incoming_request",
            Step::Emoji => "show_emoji",
            Step::Done => "done",
            Step::Cancelled => "cancelled",
            _ => "waiting",
        };
        let emoji: Vec<Value> = if self.step == Step::Emoji {
            self.emoji
                .iter()
                .filter_map(|i| EMOJI.get(*i as usize))
                .map(|(symbol, name)| json!({ "symbol": symbol, "name": name }))
                .collect()
        } else {
            Vec::new()
        };
        json!({ "phase": phase, "other": self.other_name, "emoji": emoji, "reason": self.reason })
    }

    fn mac(&self, input: &str, info: &str) -> Option<String> {
        let est = self.est.as_ref()?;
        Some(if self.mac_v2 { est.calculate_mac(input, info).to_base64() } else { est.calculate_mac_invalid_base64(input, info) })
    }

    fn check_mac(&self, input: &str, info: &str, tag: &str) -> bool {
        let Some(est) = self.est.as_ref() else { return false };
        if self.mac_v2 {
            match Mac::from_base64(tag) {
                Ok(mac) => est.verify_mac(input, info, &mac).is_ok(),
                Err(_) => false,
            }
        } else {
            est.calculate_mac_invalid_base64(input, info) == tag
        }
    }
}

fn has(list: Option<&Value>, wanted: &str) -> bool {
    list.and_then(Value::as_array).map(|a| a.iter().any(|v| v.as_str() == Some(wanted))).unwrap_or(false)
}

fn commitment(public_key: &str, start_content: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(public_key.as_bytes());
    hasher.update(canonical(start_content).as_bytes());
    vodozemac::base64_encode(hasher.finalize())
}

impl Core {
    fn ids(&self) -> Option<(String, String)> {
        self.session.as_ref().map(|s| (s.user_id.clone(), s.device_id.clone()))
    }

    fn device_label(&self, me: &str, device: &str) -> String {
        self.crypto
            .as_ref()
            .and_then(|c| c.device(me, device))
            .and_then(|d| d.name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| device.to_string())
    }

    /// Sends one verification message to the device we are verifying with.
    fn vsend(&mut self, kind: &str, mut content: Value, now: u64) {
        let Some((me, _)) = self.ids() else { return };
        let Some(v) = self.verif.as_ref() else { return };
        if let Some(map) = content.as_object_mut() {
            map.insert("transaction_id".into(), json!(v.txn));
        }
        let mut devices = serde_json::Map::new();
        if v.other_device.is_empty() {
            for d in &v.requested_devices {
                devices.insert(d.clone(), content.clone());
            }
        } else {
            devices.insert(v.other_device.clone(), content);
        }
        if devices.is_empty() {
            return;
        }
        self.queue_to_device(&format!("m.key.verification.{kind}"), json!({ me: devices }), now);
    }

    /// Cancels from our side and shows why.
    fn vcancel(&mut self, code: &str, reason: &str, now: u64) {
        self.vsend("cancel", json!({ "code": code, "reason": reason }), now);
        if let Some(v) = self.verif.as_mut() {
            v.step = Step::Cancelled;
            v.reason = Some(reason.to_string());
            v.sas = None;
            v.est = None;
        }
    }

    pub(crate) fn verify_failed(&mut self) {
        if let Some(v) = self.verif.as_mut() {
            if v.active() {
                v.step = Step::Cancelled;
                v.reason = Some("Could not reach the server.".into());
            }
        }
    }

    pub(crate) fn verify_tick(&mut self, now: u64) {
        let timed_out = self.verif.as_ref().map(|v| v.active() && now.saturating_sub(v.started_ms) > TIMEOUT_MS).unwrap_or(false);
        if timed_out {
            self.vcancel("m.timeout", "The verification took too long.", now);
            self.bump();
        }
    }

    pub(crate) fn verify_start(&mut self, now: u64) {
        let Some((me, my_device)) = self.ids() else { return };
        if self.verif.as_ref().map(|v| v.active()).unwrap_or(false) {
            return;
        }
        let devices: Vec<String> = self
            .crypto
            .as_ref()
            .and_then(|c| c.users.get(&me))
            .map(|u| u.devices.keys().filter(|d| **d != my_device).cloned().collect())
            .unwrap_or_default();
        if devices.is_empty() {
            self.verif = None;
            self.set_error("No other signed-in device was found to verify with.");
            return;
        }
        let txn = self.next_txn(now);
        let mut v = Verification::new(txn, Step::Requested, now);
        v.requested_devices = devices;
        self.verif = Some(v);
        self.vsend("request", json!({ "from_device": my_device, "methods": ["m.sas.v1"], "timestamp": now }), now);
    }

    pub(crate) fn verify_accept(&mut self, now: u64) {
        let Some((_, my_device)) = self.ids() else { return };
        let Some(v) = self.verif.as_mut() else { return };
        match v.step {
            Step::Done | Step::Cancelled => self.verif = None,
            Step::Incoming => {
                if let Some(start) = v.legacy_start.take() {
                    self.accept_start(&start, now);
                } else {
                    v.step = Step::Ready;
                    self.vsend("ready", json!({ "from_device": my_device, "methods": ["m.sas.v1"] }), now);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn verify_confirm(&mut self, now: u64) {
        let Some((me, my_device)) = self.ids() else { return };
        let Some(v) = self.verif.as_ref() else { return };
        match v.step {
            Step::Done | Step::Cancelled => {
                self.verif = None;
                return;
            }
            Step::Emoji => {}
            _ => return,
        }
        let Some(crypto) = self.crypto.as_ref() else { return };
        let base = format!("MATRIX_KEY_VERIFICATION_MAC{me}{my_device}{me}{}{}", v.other_device, v.txn);
        let mut keys: Vec<(String, String)> = vec![(format!("ed25519:{my_device}"), crypto.ed_key())];
        // Vouch for the account's master key only if this device has itself checked it.
        if let (Some(trusted), Some(master)) = (&crypto.trusted_master, &crypto.master_key) {
            if trusted == master {
                keys.push((format!("ed25519:{master}"), master.clone()));
            }
        }
        keys.sort();
        let mut mac = serde_json::Map::new();
        for (id, key) in &keys {
            let Some(tag) = v.mac(key, &format!("{base}{id}")) else { return };
            mac.insert(id.clone(), json!(tag));
        }
        let id_list = keys.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(",");
        let Some(keys_tag) = v.mac(&id_list, &format!("{base}KEY_IDS")) else { return };
        self.vsend("mac", json!({ "mac": mac, "keys": keys_tag }), now);
        if let Some(v) = self.verif.as_mut() {
            v.step = Step::Confirmed;
        }
        self.finish_if_ready(now);
    }

    pub(crate) fn verify_cancel(&mut self, now: u64) {
        let Some(v) = self.verif.as_ref() else { return };
        if v.active() {
            if v.step == Step::Emoji {
                self.vsend("cancel", json!({ "code": "m.mismatched_sas", "reason": "The emoji did not match." }), now);
            } else {
                self.vsend("cancel", json!({ "code": "m.user", "reason": "Cancelled by the user." }), now);
            }
        }
        self.verif = None;
    }

    /// Both sides have confirmed once we have sent our MAC and theirs checks out.
    fn finish_if_ready(&mut self, now: u64) {
        let Some((me, my_device)) = self.ids() else { return };
        let Some(v) = self.verif.as_ref() else { return };
        if v.step != Step::Confirmed {
            return;
        }
        let Some(their) = v.their_mac.clone() else { return };
        let base = format!("MATRIX_KEY_VERIFICATION_MAC{me}{}{me}{my_device}{}", v.other_device, v.txn);
        let Some(crypto) = self.crypto.as_ref() else { return };
        let Some(mac_map) = their.get("mac").and_then(Value::as_object) else {
            self.vcancel("m.invalid_message", "The other device sent something unexpected.", now);
            return;
        };
        let mut ids: Vec<&str> = mac_map.keys().map(|k| k.as_str()).collect();
        ids.sort();
        let keys_ok = str_of(&their, "keys").map(|tag| v.check_mac(&ids.join(","), &format!("{base}KEY_IDS"), tag)).unwrap_or(false);
        let device_id = format!("ed25519:{}", v.other_device);
        let device_key = crypto.device(&me, &v.other_device).map(|d| d.ed.clone());
        let mut device_ok = false;
        let mut bad = !keys_ok;
        let mut master: Option<String> = None;
        for (id, tag) in mac_map {
            let Some(tag) = tag.as_str() else { continue };
            if *id == device_id {
                match &device_key {
                    Some(key) if v.check_mac(key, &format!("{base}{id}"), tag) => device_ok = true,
                    _ => bad = true,
                }
                continue;
            }
            // A cross-signing key is named after itself: `ed25519:<the public key>`.
            let Some(name) = id.strip_prefix("ed25519:") else { continue };
            let is_master = match &crypto.master_key {
                Some(known) => known == name,
                None => crypto.device(&me, name).is_none() && vodozemac::Ed25519PublicKey::from_base64(name).is_ok(),
            };
            if is_master {
                if v.check_mac(name, &format!("{base}{id}"), tag) {
                    master = Some(name.to_string());
                } else {
                    bad = true;
                }
            }
        }
        if bad || !device_ok {
            self.vcancel("m.key_mismatch", "The other device's keys did not check out.", now);
            return;
        }
        self.vsend("done", json!({}), now);
        if let Some(c) = self.crypto.as_mut() {
            if let Some(m) = master {
                if c.trusted_master.as_deref() != Some(m.as_str()) {
                    c.trusted_master = Some(m);
                    c.changed = true;
                }
            }
            // Ask the server again: the other device will now sign this one.
            c.mark_changed(&me);
        }
        if let Some(v) = self.verif.as_mut() {
            v.step = Step::Done;
            v.sas = None;
            v.est = None;
        }
    }

    /// We are the accepting side: answer a "start".
    fn accept_start(&mut self, start: &Value, now: u64) {
        let supported = str_of(start, "method") == Some("m.sas.v1")
            && has(start.get("key_agreement_protocols"), KEY_AGREEMENT)
            && has(start.get("hashes"), "sha256")
            && (has(start.get("message_authentication_codes"), MAC_V2) || has(start.get("message_authentication_codes"), MAC_V1))
            && has(start.get("short_authentication_string"), "emoji");
        if !supported {
            self.vcancel("m.unknown_method", "The other device does not support emoji verification.", now);
            return;
        }
        let sas = Sas::new();
        let commit = commitment(&sas.public_key().to_base64(), start);
        let mac_v2 = has(start.get("message_authentication_codes"), MAC_V2);
        let Some(v) = self.verif.as_mut() else { return };
        v.sas = Some(sas);
        v.we_started = false;
        v.mac_v2 = mac_v2;
        v.start_content = Some(start.clone());
        v.step = Step::Accepted;
        self.vsend(
            "accept",
            json!({
                "method": "m.sas.v1",
                "key_agreement_protocol": KEY_AGREEMENT,
                "hash": "sha256",
                "message_authentication_code": if mac_v2 { MAC_V2 } else { MAC_V1 },
                "short_authentication_string": ["emoji"],
                "commitment": commit,
            }),
            now,
        );
    }

    /// Both keys are known: work out the emoji.
    fn establish(&mut self, their_key: &str, now: u64) {
        let Some((me, my_device)) = self.ids() else { return };
        let Some(v) = self.verif.as_mut() else { return };
        let Some(sas) = v.sas.take() else { return };
        let ours = sas.public_key().to_base64();
        let Ok(est) = sas.diffie_hellman_with_raw(their_key) else {
            self.vcancel("m.invalid_message", "The other device sent an unusable key.", now);
            return;
        };
        let (first, second) = if v.we_started {
            (format!("{me}|{my_device}|{ours}"), format!("{me}|{}|{their_key}", v.other_device))
        } else {
            (format!("{me}|{}|{their_key}", v.other_device), format!("{me}|{my_device}|{ours}"))
        };
        let info = format!("MATRIX_KEY_VERIFICATION_SAS|{first}|{second}|{}", v.txn);
        v.emoji = est.bytes(&info).emoji_indices().to_vec();
        v.est = Some(est);
        v.step = Step::Emoji;
    }

    pub(crate) fn on_verification(&mut self, kind: &str, sender: &str, content: &Value, now: u64) {
        let Some((me, my_device)) = self.ids() else { return };
        // Only this account's own devices are verified here.
        if sender != me {
            return;
        }
        let Some(txn) = str_of(content, "transaction_id") else { return };
        let what = kind.strip_prefix("m.key.verification.").unwrap_or("");
        let busy = self.verif.as_ref().map(|v| v.active()).unwrap_or(false);
        let same = self.verif.as_ref().map(|v| v.txn == txn).unwrap_or(false);
        self.bump();

        if what == "request" {
            let from = str_of(content, "from_device").unwrap_or("");
            let ts = content.get("timestamp").and_then(Value::as_u64).unwrap_or(now);
            let fresh = ts + TIMEOUT_MS > now && ts < now + 5 * 60 * 1000;
            if busy || from.is_empty() || from == my_device || !fresh || !has(content.get("methods"), "m.sas.v1") {
                return;
            }
            let mut v = Verification::new(txn.to_string(), Step::Incoming, now);
            v.other_device = from.to_string();
            v.other_name = self.device_label(&me, from);
            self.verif = Some(v);
            return;
        }
        if what == "start" && !busy {
            // A device that starts without asking first (older clients do this).
            let from = str_of(content, "from_device").unwrap_or("");
            if from.is_empty() || from == my_device {
                return;
            }
            let mut v = Verification::new(txn.to_string(), Step::Incoming, now);
            v.other_device = from.to_string();
            v.other_name = self.device_label(&me, from);
            v.legacy_start = Some(content.clone());
            self.verif = Some(v);
            return;
        }
        // Everything else must belong to the verification in progress.
        if !same || !busy {
            return;
        }
        let step = self.verif.as_ref().map(|v| v.step).unwrap_or(Step::Cancelled);
        match (what, step) {
            ("ready", Step::Requested) => {
                let from = str_of(content, "from_device").unwrap_or("").to_string();
                if from.is_empty() || !has(content.get("methods"), "m.sas.v1") {
                    self.vcancel("m.unknown_method", "The other device does not support emoji verification.", now);
                    return;
                }
                // Tell the devices that did not answer to stop asking their user.
                let others: Vec<String> = self.verif.as_ref().map(|v| v.requested_devices.iter().filter(|d| **d != from).cloned().collect()).unwrap_or_default();
                if !others.is_empty() {
                    let mut map = serde_json::Map::new();
                    for d in others {
                        map.insert(d, json!({ "transaction_id": txn, "code": "m.accepted", "reason": "Another device answered." }));
                    }
                    self.queue_to_device("m.key.verification.cancel", json!({ me.clone(): map }), now);
                }
                let label = self.device_label(&me, &from);
                let start = json!({
                    "from_device": my_device,
                    "method": "m.sas.v1",
                    "transaction_id": txn,
                    "key_agreement_protocols": [KEY_AGREEMENT],
                    "hashes": ["sha256"],
                    "message_authentication_codes": [MAC_V2],
                    "short_authentication_string": ["emoji"],
                });
                if let Some(v) = self.verif.as_mut() {
                    v.other_device = from;
                    v.other_name = label;
                    v.start_content = Some(start.clone());
                    v.we_started = true;
                    v.step = Step::Started;
                }
                self.vsend("start", start, now);
            }
            ("start", Step::Ready) | ("start", Step::Started) => {
                let from = str_of(content, "from_device").unwrap_or("");
                let expected = self.verif.as_ref().map(|v| v.other_device.clone()).unwrap_or_default();
                if from != expected {
                    return;
                }
                // Both sides started at once: the smaller device id wins (same user).
                if step == Step::Started && my_device.as_str() < from {
                    return;
                }
                self.accept_start(content, now);
            }
            ("accept", Step::Started) => {
                let mac_method = str_of(content, "message_authentication_code").unwrap_or("");
                let ok = str_of(content, "key_agreement_protocol") == Some(KEY_AGREEMENT)
                    && str_of(content, "hash") == Some("sha256")
                    && mac_method == MAC_V2
                    && has(content.get("short_authentication_string"), "emoji");
                let commit = str_of(content, "commitment").map(str::to_string);
                let (true, Some(commit)) = (ok, commit) else {
                    self.vcancel("m.unknown_method", "The other device chose something this app does not support.", now);
                    return;
                };
                let sas = Sas::new();
                let key = sas.public_key().to_base64();
                if let Some(v) = self.verif.as_mut() {
                    v.commitment = Some(commit);
                    v.sas = Some(sas);
                    v.step = Step::KeySent;
                }
                self.vsend("key", json!({ "key": key }), now);
            }
            ("key", Step::Accepted) => {
                let Some(their) = str_of(content, "key") else { return };
                let ours = self.verif.as_ref().and_then(|v| v.sas.as_ref()).map(|s| s.public_key().to_base64()).unwrap_or_default();
                self.vsend("key", json!({ "key": ours }), now);
                self.establish(their, now);
            }
            ("key", Step::KeySent) => {
                let Some(their) = str_of(content, "key") else { return };
                let expected = self.verif.as_ref().and_then(|v| Some(commitment(their, v.start_content.as_ref()?)));
                let promised = self.verif.as_ref().and_then(|v| v.commitment.clone());
                if expected.is_none() || expected != promised {
                    self.vcancel("m.mismatched_commitment", "The other device changed its key. Verification stopped.", now);
                    return;
                }
                self.establish(their, now);
            }
            ("mac", Step::Emoji) | ("mac", Step::Confirmed) => {
                if let Some(v) = self.verif.as_mut() {
                    v.their_mac = Some(content.clone());
                }
                self.finish_if_ready(now);
            }
            ("done", _) => {}
            ("cancel", _) => {
                let code = str_of(content, "code").unwrap_or("");
                if code == "m.accepted" && step == Step::Incoming {
                    self.verif = None;
                    return;
                }
                let reason = match code {
                    "m.user" => "The other device cancelled.",
                    "m.timeout" => "The verification took too long.",
                    "m.mismatched_sas" => "The other device says the emoji did not match.",
                    "m.accepted" => "Another device answered.",
                    _ => "The other device stopped the verification.",
                };
                if let Some(v) = self.verif.as_mut() {
                    v.step = Step::Cancelled;
                    v.reason = Some(reason.to_string());
                    v.sas = None;
                    v.est = None;
                }
            }
            _ => {}
        }
    }
}
