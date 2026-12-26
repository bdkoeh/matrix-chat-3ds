//! The Matrix core of Matrix Chat 3DS: all protocol logic and encryption, with no I/O.
//! The C interface is described in docs/core-api.md and declared in include/mxcore.h.
mod core;
mod crypto;
mod emoji;
mod model;
mod util;
mod verify;

pub use crate::core::Core;

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use vodozemac::megolm::{GroupSession, InboundGroupSession, SessionConfig as MegolmConfig};
use vodozemac::olm::{Account, OlmMessage, SessionConfig};

#[cfg(target_os = "horizon")]
extern "C" {
    fn logLine(fmt: *const c_char, ...);
}

fn to_c(text: String) -> *mut c_char {
    // Interior NULs cannot occur in JSON text, but never fail here.
    match CString::new(text) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

unsafe fn from_c<'a>(s: *const c_char) -> Option<&'a str> {
    if s.is_null() {
        return None;
    }
    CStr::from_ptr(s).to_str().ok()
}

/// # Safety
/// `store_json` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn mx_new(store_json: *const c_char) -> *mut Core {
    Box::into_raw(Box::new(Core::new(from_c(store_json))))
}

/// # Safety
/// `core` came from `mx_new` and is not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn mx_free(core: *mut Core) {
    if !core.is_null() {
        drop(Box::from_raw(core));
    }
}

/// # Safety
/// `core` came from `mx_new`; `json` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn mx_command(core: *mut Core, json: *const c_char, now_ms: u64) {
    let (Some(core), Some(json)) = (core.as_mut(), from_c(json)) else { return };
    core.command(json, now_ms);
}

/// # Safety
/// `core` came from `mx_new`.
#[no_mangle]
pub unsafe extern "C" fn mx_poll_request(core: *mut Core, lane: c_int, now_ms: u64) -> *mut c_char {
    let Some(core) = core.as_mut() else { return std::ptr::null_mut() };
    match core.poll_request(lane, now_ms) {
        Some(text) => to_c(text),
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `core` came from `mx_new`; `body` points to `len` bytes (or is NULL with `len` 0).
#[no_mangle]
pub unsafe extern "C" fn mx_on_response(core: *mut Core, id: u32, status: c_int, body: *const u8, len: usize, now_ms: u64) {
    let Some(core) = core.as_mut() else { return };
    let bytes: &[u8] = if body.is_null() || len == 0 { &[] } else { std::slice::from_raw_parts(body, len) };
    core.on_response(id, status, bytes, now_ms);
}

/// # Safety
/// `core` came from `mx_new`.
#[no_mangle]
pub unsafe extern "C" fn mx_generation(core: *mut Core) -> u32 {
    core.as_ref().map(|c| c.generation()).unwrap_or(0)
}

/// # Safety
/// `core` came from `mx_new`.
#[no_mangle]
pub unsafe extern "C" fn mx_snapshot(core: *mut Core) -> *mut c_char {
    match core.as_ref() {
        Some(c) => to_c(c.snapshot()),
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `core` came from `mx_new`.
#[no_mangle]
pub unsafe extern "C" fn mx_take_store(core: *mut Core) -> *mut c_char {
    match core.as_mut().and_then(|c| c.take_store()) {
        Some(text) => to_c(text),
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `s` is NULL or a string returned by one of the functions above.
#[no_mangle]
pub unsafe extern "C" fn mx_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

fn selftest() -> Result<String, String> {
    let alice = Account::new();
    let mut bob = Account::new();
    bob.generate_one_time_keys(1);
    let otk = *bob.one_time_keys().values().next().ok_or("no one-time key")?;
    let mut a_sess = alice.create_outbound_session(SessionConfig::version_1(), bob.curve25519_key(), otk);
    let first = a_sess.encrypt("olm hello");
    let pre = match first {
        OlmMessage::PreKey(m) => m,
        _ => return Err("expected pre-key message".into()),
    };
    let inbound = bob.create_inbound_session(alice.curve25519_key(), &pre).map_err(|e| e.to_string())?;
    if inbound.plaintext != b"olm hello" {
        return Err("olm plaintext mismatch".into());
    }
    let mut group = GroupSession::new(MegolmConfig::version_1());
    let mut inbound_group = InboundGroupSession::new(&group.session_key(), MegolmConfig::version_1());
    let msg = group.encrypt("megolm hello");
    let out = inbound_group.decrypt(&msg).map_err(|e| e.to_string())?;
    if out.plaintext != b"megolm hello" {
        return Err("megolm plaintext mismatch".into());
    }
    let sig = alice.sign("signed");
    alice.ed25519_key().verify(b"signed", &sig).map_err(|e| e.to_string())?;
    Ok(format!("ok ed25519={}", alice.ed25519_key().to_base64()))
}

/// Runs a full Olm + Megolm + signature round trip. Returns a C string the caller frees
/// with `mxc_free`. Also routes Rust's fatal-error text to the app's log file.
#[no_mangle]
pub extern "C" fn mxc_selftest() -> *mut c_char {
    #[cfg(target_os = "horizon")]
    std::panic::set_hook(Box::new(|info| {
        if let Ok(msg) = CString::new(format!("RUST PANIC: {info}")) {
            unsafe { logLine(c"%s".as_ptr(), msg.as_ptr()) };
        }
    }));
    let text = match selftest() {
        Ok(s) => s,
        Err(e) => format!("FAILED: {e}"),
    };
    CString::new(text).unwrap_or_default().into_raw()
}

/// # Safety
/// `s` is NULL or a string returned by `mxc_selftest`.
#[no_mangle]
pub unsafe extern "C" fn mxc_free(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}
