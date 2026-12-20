use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use argon2::{Algorithm, Argon2, Params, Version};
use bytes::Bytes;
use parking_lot::Mutex;
use tokio::runtime::Runtime;

use crate::hls_remuxer::{detect_container, HlsContainerKind, HlsRecordConfig, HlsSliceRecorder};
use crate::relay::{LoopbackRelayEngine, StreamSessionConfig};
use crate::simhash::{compute_simhash64, hamming_distance, DanmakuDedupFilter};
use crate::tls_client::ProxyConfig;

static GLOBAL_RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();

fn global_runtime() -> Option<&'static Runtime> {
    let result = GLOBAL_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("purelive-core-tokio")
            .build()
            .map_err(|e| e.to_string())
    });
    result.as_ref().ok()
}

/// Runs an FFI closure inside `catch_unwind`, returning [fallback] if a panic occurs.
#[inline]
fn ffi_guard<T, F>(fallback: T, f: F) -> T
where
    F: FnOnce() -> T,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(_) => fallback,
    }
}

/// Global relay holder struct for FFI pointer
pub struct RelayHandle {
    pub engine: Arc<LoopbackRelayEngine>,
}

#[no_mangle]
pub extern "C" fn purelive_core_init() -> i32 {
    ffi_guard(-1, || match global_runtime() {
        Some(_) => 0,
        None => -1,
    })
}

/// # Safety
/// `proxy_config_json`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_create(proxy_config_json: *const c_char) -> *mut RelayHandle {
    ffi_guard(std::ptr::null_mut(), || {
        let rt = match global_runtime() {
            Some(rt) => rt,
            None => return std::ptr::null_mut(),
        };

        let proxy_config: ProxyConfig = if !proxy_config_json.is_null() {
            let c_str = unsafe { CStr::from_ptr(proxy_config_json) };
            if let Ok(json_str) = c_str.to_str() {
                serde_json::from_str(json_str).unwrap_or_default()
            } else {
                ProxyConfig::default()
            }
        } else {
            ProxyConfig::default()
        };

        let rt_handle = rt.handle().clone();
        let result = rt.block_on(async {
            LoopbackRelayEngine::start(proxy_config, rt_handle).await
        });

        match result {
            Ok(engine) => {
                let handle = Box::new(RelayHandle { engine });
                Box::into_raw(handle)
            }
            Err(_) => std::ptr::null_mut(),
        }
    })
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_relay_create`.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_get_port(handle: *mut RelayHandle) -> u16 {
    ffi_guard(0, || {
        if handle.is_null() {
            return 0;
        }
        let handle = unsafe { &*handle };
        handle.engine.port()
    })
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_relay_create`.
/// `session_config_json`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_register_session(
    handle: *mut RelayHandle,
    session_config_json: *const c_char,
) -> *mut c_char {
    ffi_guard(std::ptr::null_mut(), || {
        if handle.is_null() || session_config_json.is_null() {
            return std::ptr::null_mut();
        }
        let handle = unsafe { &*handle };
        let c_str = unsafe { CStr::from_ptr(session_config_json) };

        let config: StreamSessionConfig = match c_str.to_str() {
            Ok(s) => match serde_json::from_str(s) {
                Ok(c) => c,
                Err(_) => return std::ptr::null_mut(),
            },
            Err(_) => return std::ptr::null_mut(),
        };

        let loopback_url = handle.engine.register_session(config);
        match CString::new(loopback_url) {
            Ok(c_res) => c_res.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    })
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_relay_create`.
/// `session_id`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_unregister_session(
    handle: *mut RelayHandle,
    session_id: *const c_char,
) {
    ffi_guard((), || {
        if handle.is_null() || session_id.is_null() {
            return;
        }
        let handle = unsafe { &*handle };
        let c_str = unsafe { CStr::from_ptr(session_id) };
        if let Ok(id) = c_str.to_str() {
            handle.engine.unregister_session(id);
        }
    });
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_relay_create`.
/// Non-null string arguments must point to valid NUL-terminated C strings.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_start_record(
    handle: *mut RelayHandle,
    session_id: *const c_char,
    output_dir: *const c_char,
    file_prefix: *const c_char,
    max_duration_secs: u64,
    max_bytes: u64,
) -> i32 {
    ffi_guard(-99, || {
        if handle.is_null()
            || session_id.is_null()
            || output_dir.is_null()
            || file_prefix.is_null()
        {
            return -1;
        }
        let handle = unsafe { &*handle };

        let sid = match unsafe { CStr::from_ptr(session_id) }.to_str() {
            Ok(s) => s,
            Err(_) => return -2,
        };
        let out = match unsafe { CStr::from_ptr(output_dir) }.to_str() {
            Ok(s) => PathBuf::from(s),
            Err(_) => return -3,
        };
        let prefix = match unsafe { CStr::from_ptr(file_prefix) }.to_str() {
            Ok(s) => s.to_string(),
            Err(_) => return -4,
        };

        if handle
            .engine
            .start_record(sid, out, prefix, max_duration_secs, max_bytes)
        {
            0
        } else {
            1
        }
    })
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_relay_create`.
/// `session_id`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_stop_record(
    handle: *mut RelayHandle,
    session_id: *const c_char,
) -> i32 {
    ffi_guard(-99, || {
        if handle.is_null() || session_id.is_null() {
            return -1;
        }
        let handle = unsafe { &*handle };
        let sid = match unsafe { CStr::from_ptr(session_id) }.to_str() {
            Ok(s) => s,
            Err(_) => return -2,
        };

        if handle.engine.stop_record(sid) {
            0
        } else {
            1
        }
    })
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_relay_create`.
/// `session_id`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_is_recording(
    handle: *mut RelayHandle,
    session_id: *const c_char,
) -> i32 {
    ffi_guard(0, || {
        if handle.is_null() || session_id.is_null() {
            return 0;
        }
        let handle = unsafe { &*handle };
        let sid = match unsafe { CStr::from_ptr(session_id) }.to_str() {
            Ok(s) => s,
            Err(_) => return 0,
        };

        if handle.engine.is_recording(sid) {
            1
        } else {
            0
        }
    })
}

/// # Safety
/// `handle`, if non-null, must be a unique pointer returned by `purelive_relay_create`
/// that has not already been destroyed.
#[no_mangle]
pub unsafe extern "C" fn purelive_relay_destroy(handle: *mut RelayHandle) {
    ffi_guard((), || {
        if handle.is_null() {
            return;
        }
        let handle = unsafe { Box::from_raw(handle) };
        handle.engine.shutdown();
    });
}

/// # Safety
/// `ptr`, if non-null, must have been returned by this library via `CString::into_raw`
/// and must not be freed more than once.
#[no_mangle]
pub unsafe extern "C" fn purelive_free_string(ptr: *mut c_char) {
    ffi_guard((), || {
        if !ptr.is_null() {
            unsafe {
                let _ = CString::from_raw(ptr);
            }
        }
    });
}

/// Danmaku deduplication filter handle for FFI
pub struct DanmakuFilterHandle {
    pub filter: DanmakuDedupFilter,
}

/// # Safety
/// `text`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_simhash64(text: *const c_char) -> u64 {
    ffi_guard(0, || {
        if text.is_null() {
            return 0;
        }
        let c_str = unsafe { CStr::from_ptr(text) };
        if let Ok(s) = c_str.to_str() {
            compute_simhash64(s)
        } else {
            0
        }
    })
}

#[no_mangle]
pub extern "C" fn purelive_hamming_distance(h1: u64, h2: u64) -> u32 {
    ffi_guard(u32::MAX, || hamming_distance(h1, h2))
}

#[no_mangle]
pub extern "C" fn purelive_danmaku_filter_create(
    capacity: usize,
    threshold: u32,
) -> *mut DanmakuFilterHandle {
    ffi_guard(std::ptr::null_mut(), || {
        let filter = DanmakuDedupFilter::new(capacity, threshold);
        Box::into_raw(Box::new(DanmakuFilterHandle { filter }))
    })
}

/// # Safety
/// `handle`, if non-null, must be a live pointer returned by `purelive_danmaku_filter_create`.
/// `text`, if non-null, must point to a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn purelive_danmaku_filter_is_duplicate(
    handle: *mut DanmakuFilterHandle,
    text: *const c_char,
) -> bool {
    ffi_guard(false, || {
        if handle.is_null() || text.is_null() {
            return false;
        }
        let filter_ref = unsafe { &*handle };
        let c_str = unsafe { CStr::from_ptr(text) };
        if let Ok(s) = c_str.to_str() {
            filter_ref.filter.is_duplicate(s)
        } else {
            false
        }
    })
}

/// # Safety
/// `handle`, if non-null, must be a unique pointer returned by `purelive_danmaku_filter_create`
/// that has not already been freed.
#[no_mangle]
pub unsafe extern "C" fn purelive_danmaku_filter_free(handle: *mut DanmakuFilterHandle) {
    ffi_guard((), || {
        if !handle.is_null() {
            unsafe {
                drop(Box::from_raw(handle));
            }
        }
    });
}

/// Derives a key using RFC 9106 Argon2id. Returns `0` on success, negative on error.
///
/// # Safety
/// `pass_ptr` (for `pass_len` bytes), `salt_ptr` (for `salt_len` bytes), and `out_ptr`
/// (for `out_len` writable bytes) must be valid pointers for their respective lengths.
#[no_mangle]
pub unsafe extern "C" fn purelive_argon2id_derive(
    pass_ptr: *const u8,
    pass_len: usize,
    salt_ptr: *const u8,
    salt_len: usize,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
    out_ptr: *mut u8,
    out_len: usize,
) -> i32 {
    ffi_guard(-99, || {
        if out_ptr.is_null() || out_len == 0 || salt_ptr.is_null() || salt_len < 8 {
            return -1;
        }
        if pass_len > 0 && pass_ptr.is_null() {
            return -1;
        }
        let pass = if pass_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(pass_ptr, pass_len) }
        };
        let salt = unsafe { std::slice::from_raw_parts(salt_ptr, salt_len) };
        let out = unsafe { std::slice::from_raw_parts_mut(out_ptr, out_len) };

        let params = match Params::new(memory_kib, iterations, parallelism, Some(out_len)) {
            Ok(p) => p,
            Err(_) => return -2,
        };
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        match argon2.hash_password_into(pass, salt, out) {
            Ok(()) => 0,
            Err(_) => -3,
        }
    })
}

/// Opaque zero-copy HLS (MPEG-TS / fMP4) slice recorder handle for FFI.
pub struct HlsRecorderHandle {
    pub recorder: Mutex<HlsSliceRecorder>,
}

/// Detects whether the byte slice is MPEG-TS (`1`), fMP4/CMAF (`2`), or unknown (`0`).
///
/// # Safety
/// `data_ptr`, if non-null, must be readable for `data_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn purelive_hls_detect_container(data_ptr: *const u8, data_len: usize) -> i32 {
    ffi_guard(0, || {
        if data_ptr.is_null() || data_len == 0 {
            return 0;
        }
        let slice = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
        match detect_container(slice) {
            Some(HlsContainerKind::MpegTs) => 1,
            Some(HlsContainerKind::Fmp4) => 2,
            None => 0,
        }
    })
}

/// Creates a zero-copy HLS slice recorder handle.
///
/// # Safety
/// `output_dir` and `file_prefix` must be valid NUL-terminated UTF-8 C strings.
#[no_mangle]
pub unsafe extern "C" fn purelive_hls_recorder_create(
    output_dir: *const c_char,
    file_prefix: *const c_char,
    max_slice_duration_ms: u64,
    max_slice_bytes: u64,
) -> *mut HlsRecorderHandle {
    ffi_guard(std::ptr::null_mut(), || {
        if output_dir.is_null() || file_prefix.is_null() {
            return std::ptr::null_mut();
        }
        let out = match unsafe { CStr::from_ptr(output_dir) }.to_str() {
            Ok(s) => PathBuf::from(s),
            Err(_) => return std::ptr::null_mut(),
        };
        let prefix = match unsafe { CStr::from_ptr(file_prefix) }.to_str() {
            Ok(s) => s.to_string(),
            Err(_) => return std::ptr::null_mut(),
        };
        let recorder = HlsSliceRecorder::new(HlsRecordConfig {
            output_dir: out,
            file_prefix: prefix,
            max_slice_duration_ms,
            max_slice_bytes,
        });
        Box::into_raw(Box::new(HlsRecorderHandle {
            recorder: Mutex::new(recorder),
        }))
    })
}

/// Sets the cached fMP4 `#EXT-X-MAP` initialization segment (`ftyp` + `moov`).
///
/// # Safety
/// `handle` must be a live pointer from `purelive_hls_recorder_create`.
/// `data_ptr` must be readable for `data_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn purelive_hls_recorder_set_init(
    handle: *mut HlsRecorderHandle,
    data_ptr: *const u8,
    data_len: usize,
) -> i32 {
    ffi_guard(-99, || {
        if handle.is_null() || data_ptr.is_null() || data_len == 0 {
            return -1;
        }
        let h = unsafe { &*handle };
        let slice = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
        h.recorder
            .lock()
            .set_fmp4_init_segment(Bytes::copy_from_slice(slice));
        0
    })
}

/// Pushes one MPEG-TS or fMP4 HLS segment into the zero-copy slicer.
/// Returns `0` on success, negative on error.
///
/// # Safety
/// `handle` must be a live pointer from `purelive_hls_recorder_create`.
/// `data_ptr` must be readable for `data_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn purelive_hls_recorder_push(
    handle: *mut HlsRecorderHandle,
    data_ptr: *const u8,
    data_len: usize,
    duration_ms: u64,
    discontinuity: bool,
) -> i32 {
    ffi_guard(-99, || {
        if handle.is_null() || data_ptr.is_null() || data_len == 0 {
            return -1;
        }
        let h = unsafe { &*handle };
        let slice = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
        match h
            .recorder
            .lock()
            .push_segment(Bytes::copy_from_slice(slice), duration_ms, discontinuity)
        {
            Ok(()) => 0,
            Err(_) => -2,
        }
    })
}

/// Flushes and finalizes the current HLS recording slice. Returns `0` on success.
///
/// # Safety
/// `handle` must be a live pointer from `purelive_hls_recorder_create`.
#[no_mangle]
pub unsafe extern "C" fn purelive_hls_recorder_finish(handle: *mut HlsRecorderHandle) -> i32 {
    ffi_guard(-99, || {
        if handle.is_null() {
            return -1;
        }
        let h = unsafe { &*handle };
        match h.recorder.lock().finish() {
            Ok(()) => 0,
            Err(_) => -2,
        }
    })
}

/// Frees an `HlsRecorderHandle` created by `purelive_hls_recorder_create`.
///
/// # Safety
/// `handle`, if non-null, must be a unique live pointer that has not already been freed.
#[no_mangle]
pub unsafe extern "C" fn purelive_hls_recorder_free(handle: *mut HlsRecorderHandle) {
    ffi_guard((), || {
        if !handle.is_null() {
            unsafe {
                drop(Box::from_raw(handle));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_core_init_and_null_guards() {
        assert_eq!(purelive_core_init(), 0);
        unsafe {
            assert_eq!(purelive_relay_get_port(std::ptr::null_mut()), 0);
            assert!(
                purelive_relay_register_session(std::ptr::null_mut(), std::ptr::null()).is_null()
            );
            assert_eq!(
                purelive_relay_start_record(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0
                ),
                -1
            );
            assert_eq!(
                purelive_relay_stop_record(std::ptr::null_mut(), std::ptr::null()),
                -1
            );
            assert_eq!(
                purelive_relay_is_recording(std::ptr::null_mut(), std::ptr::null()),
                0
            );
            assert_eq!(purelive_simhash64(std::ptr::null()), 0);
            assert!(!purelive_danmaku_filter_is_duplicate(
                std::ptr::null_mut(),
                std::ptr::null()
            ));
        }
    }

    #[test]
    fn test_ffi_guard_catches_panic() {
        let result = ffi_guard(-1, || -> i32 {
            panic!("simulated internal panic");
        });
        assert_eq!(result, -1);
    }

    #[test]
    fn test_argon2id_ffi_derives_deterministic_32_byte_key() {
        let pass = b"correct-horse-battery";
        let salt = b"0123456789abcdef";
        let mut out1 = [0u8; 32];
        let mut out2 = [0u8; 32];
        unsafe {
            let rc1 = purelive_argon2id_derive(
                pass.as_ptr(),
                pass.len(),
                salt.as_ptr(),
                salt.len(),
                8192,
                2,
                1,
                out1.as_mut_ptr(),
                out1.len(),
            );
            let rc2 = purelive_argon2id_derive(
                pass.as_ptr(),
                pass.len(),
                salt.as_ptr(),
                salt.len(),
                8192,
                2,
                1,
                out2.as_mut_ptr(),
                out2.len(),
            );
            assert_eq!(rc1, 0);
            assert_eq!(rc2, 0);
            assert_eq!(out1, out2);
            assert_ne!(out1, [0u8; 32]);
            assert_eq!(
                purelive_argon2id_derive(
                    pass.as_ptr(),
                    pass.len(),
                    salt.as_ptr(),
                    4,
                    8192,
                    2,
                    1,
                    out2.as_mut_ptr(),
                    out2.len(),
                ),
                -1
            );
        }
    }

    #[test]
    fn test_hls_recorder_ffi_detect_and_slice() {
        let mut ts_pkt = [0u8; 188];
        ts_pkt[0] = 0x47;
        ts_pkt[1] = 0x40; // PUSI + PAT PID 0
        ts_pkt[3] = 0x10;
        let dir = std::env::temp_dir().join(format!("purelive_hls_ffi_{}", std::process::id()));
        let c_dir = CString::new(dir.to_string_lossy().as_bytes()).unwrap();
        let c_prefix = CString::new("live").unwrap();
        unsafe {
            assert_eq!(purelive_hls_detect_container(ts_pkt.as_ptr(), ts_pkt.len()), 1);
            let handle = purelive_hls_recorder_create(c_dir.as_ptr(), c_prefix.as_ptr(), 60_000, 0);
            assert!(!handle.is_null());
            assert_eq!(purelive_hls_recorder_push(handle, ts_pkt.as_ptr(), ts_pkt.len(), 2000, false), 0);
            assert_eq!(purelive_hls_recorder_finish(handle), 0);
            purelive_hls_recorder_free(handle);
        }
        assert!(dir.join("live_part001.ts").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
