//! Minimal panic-safe C ABI surface for Dart `dart:ffi` worker isolates.
//!
//! All business logic stays in the 100% safe [`crate::rpc`] module; this file
//! handles solely NUL-terminated UTF-8 pointer marshalling and ownership transfer.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::rpc::{dispatch_rpc_json, poll_events_json};

fn to_c_string(s: String) -> *mut c_char {
    let sanitized = if s.contains('\0') {
        s.replace('\0', "")
    } else {
        s
    };
    CString::new(sanitized)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn c_error(code: &str, detail: &str) -> *mut c_char {
    to_c_string(
        serde_json::json!({
            "ok": false,
            "error": { "code": code, "detail": detail }
        })
        .to_string(),
    )
}

/// Calls any safe JSON RPC method registered in [`crate::rpc::dispatch_rpc_json`].
/// Caller must release the returned pointer using [`prism_rpc_free_string`].
///
/// # Safety
/// `method` and `params_json`, when non-null, must point to valid NUL-terminated UTF-8 C strings.
#[no_mangle]
pub unsafe extern "C" fn prism_rpc_call(
    method: *const c_char,
    params_json: *const c_char,
) -> *mut c_char {
    if method.is_null() {
        return c_error("validation", "null method pointer");
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let method_str = match unsafe { CStr::from_ptr(method) }.to_str() {
            Ok(s) => s,
            Err(e) => return c_error("validation", &format!("invalid method UTF-8: {e}")),
        };
        let params_str = if params_json.is_null() {
            "{}"
        } else {
            match unsafe { CStr::from_ptr(params_json) }.to_str() {
                Ok(s) => s,
                Err(e) => return c_error("validation", &format!("invalid params UTF-8: {e}")),
            }
        };
        to_c_string(dispatch_rpc_json(method_str, params_str))
    }));
    res.unwrap_or_else(|_| c_error("io", "native panic caught in prism_rpc_call"))
}

/// Polls buffered backend-to-UI events newer than `since_seq`.
/// Caller must release the returned pointer using [`prism_rpc_free_string`].
#[no_mangle]
pub extern "C" fn prism_rpc_poll_events(since_seq: u64, max_events: u32) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        to_c_string(poll_events_json(since_seq, max_events))
    }));
    res.unwrap_or_else(|_| c_error("io", "native panic caught in prism_rpc_poll_events"))
}

/// Frees a heap string previously allocated by `prism_rpc_call` or `prism_rpc_poll_events`.
///
/// # Safety
/// `ptr` must be null or a pointer returned by this library that has not yet been freed.
#[no_mangle]
pub unsafe extern "C" fn prism_rpc_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            drop(CString::from_raw(ptr));
        }
    }
}
