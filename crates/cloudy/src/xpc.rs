//! Minimal XPC Mach service listener for `cloudy serve` (ADR-0019,
//! ADR-0020): string fields, one file descriptor, one reply per message.
//! The only unsafe code in cloudy: Apple's C XPC API, which takes handler
//! blocks (`block2`). Everything above it is safe Rust.
#![allow(unsafe_code)]

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::fd::{FromRawFd, OwnedFd},
    sync::Arc,
};

use block2::{Block, RcBlock};

type Obj = *mut c_void;

const XPC_CONNECTION_MACH_SERVICE_LISTENER: u64 = 1;

// In libSystem (libxpc), linked by default on macOS.
unsafe extern "C" {
    static _xpc_type_connection: u8;
    static _xpc_type_dictionary: u8;
    fn xpc_connection_create_mach_service(name: *const c_char, queue: Obj, flags: u64) -> Obj;
    fn xpc_connection_set_event_handler(conn: Obj, handler: &Block<dyn Fn(Obj)>);
    fn xpc_connection_resume(conn: Obj);
    fn xpc_get_type(obj: Obj) -> *const u8;
    fn xpc_dictionary_get_string(dict: Obj, key: *const c_char) -> *const c_char;
    fn xpc_dictionary_dup_fd(dict: Obj, key: *const c_char) -> c_int;
    fn xpc_dictionary_create_reply(dict: Obj) -> Obj;
    fn xpc_dictionary_set_string(dict: Obj, key: *const c_char, value: *const c_char);
    fn xpc_dictionary_get_remote_connection(dict: Obj) -> Obj;
    fn xpc_connection_send_message(conn: Obj, msg: Obj);
    fn xpc_retain(obj: Obj) -> Obj;
    fn xpc_release(obj: Obj);
}

fn is(obj: Obj, ty: *const u8) -> bool {
    // SAFETY: `obj` is a live XPC object handed to us by libxpc.
    unsafe { xpc_get_type(obj) == ty }
}

/// One incoming message, retained until replied to or dropped.
pub struct Request(Obj);

// SAFETY: XPC objects are reference counted and thread-safe; the message
// is only read and answered, never mutated.
unsafe impl Send for Request {}

impl Request {
    pub fn string(&self, key: &CStr) -> Option<String> {
        // SAFETY: valid dictionary and NUL-terminated key; the returned
        // pointer lives as long as the message, and is copied at once.
        unsafe {
            let p = xpc_dictionary_get_string(self.0, key.as_ptr());
            (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
        }
    }

    /// A duplicate of the file descriptor under `key`, owned by the caller.
    pub fn fd(&self, key: &CStr) -> Option<OwnedFd> {
        // SAFETY: `dup_fd` returns a fresh descriptor (or -1) that nobody
        // else owns.
        unsafe {
            let fd = xpc_dictionary_dup_fd(self.0, key.as_ptr());
            (fd >= 0).then(|| OwnedFd::from_raw_fd(fd))
        }
    }

    /// Answer with string fields. A message sent without expecting a reply
    /// gets none.
    pub fn reply(self, fields: &[(&CStr, &str)]) {
        // SAFETY: the message is retained by `self`; the reply is created,
        // filled with NUL-terminated strings, sent and released here.
        unsafe {
            let reply = xpc_dictionary_create_reply(self.0);
            if reply.is_null() {
                return;
            }
            for (k, v) in fields {
                let v = CString::new(v.replace('\0', "")).unwrap_or_default();
                xpc_dictionary_set_string(reply, k.as_ptr(), v.as_ptr());
            }
            xpc_connection_send_message(xpc_dictionary_get_remote_connection(self.0), reply);
            xpc_release(reply);
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: balances the retain in `listen`.
        unsafe { xpc_release(self.0) }
    }
}

/// Listen on the launchd Mach service `name` (the agent's `MachServices`).
/// `handle` runs on an XPC queue for each message; answer slow requests
/// from another thread. The listener lives for the rest of the process.
pub fn listen(name: &CStr, handle: impl Fn(Request) + Send + Sync + 'static) {
    let handle = Arc::new(handle);
    let on_peer = RcBlock::new(move |peer: Obj| {
        // Type tags are compared by address, never read.
        if !is(peer, &raw const _xpc_type_connection) {
            return; // listener errors: nothing to do
        }
        let handle = Arc::clone(&handle);
        let on_message = RcBlock::new(move |msg: Obj| {
            if is(msg, &raw const _xpc_type_dictionary) {
                // SAFETY: retained here, released by `Request::drop`.
                handle(Request(unsafe { xpc_retain(msg) }));
            } // else a connection error: the peer went away
        });
        // SAFETY: `peer` is a new connection; libxpc copies the block and
        // keeps the resumed connection alive until it is invalidated.
        unsafe {
            xpc_connection_set_event_handler(peer, &on_message);
            xpc_connection_resume(peer);
        }
    });
    // SAFETY: valid NUL-terminated name, default queue. The listener is
    // never released: it serves until the process exits.
    unsafe {
        let listener = xpc_connection_create_mach_service(
            name.as_ptr(),
            std::ptr::null_mut(),
            XPC_CONNECTION_MACH_SERVICE_LISTENER,
        );
        xpc_connection_set_event_handler(listener, &on_peer);
        xpc_connection_resume(listener);
    }
}
