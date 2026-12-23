use libloading::{Library, Symbol};
use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

#[repr(C)]
pub struct MpvHandle {
    _private: [u8; 0],
}

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[derive(Debug, Error)]
pub enum FfiError {
    #[error("libmpv-2.dll could not be located or loaded: {0}")]
    DllLoad(String),
    #[error("Required symbol missing from libmpv-2.dll: {0}")]
    Symbol(String),
}

type FnApiVersion = unsafe extern "C" fn() -> c_ulong;
type FnErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnCreate = unsafe extern "C" fn() -> *mut MpvHandle;
type FnInitialize = unsafe extern "C" fn(*mut MpvHandle) -> c_int;
type FnTerminateDestroy = unsafe extern "C" fn(*mut MpvHandle);
type FnSetOption = unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnSetOptionString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnSetProperty =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnSetPropertyString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnGetProperty =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnGetPropertyString = unsafe extern "C" fn(*mut MpvHandle, *const c_char) -> *mut c_char;
type FnCommand = unsafe extern "C" fn(*mut MpvHandle, *mut *const c_char) -> c_int;
type FnObserveProperty = unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int) -> c_int;
type FnWaitEvent = unsafe extern "C" fn(*mut MpvHandle, f64) -> *mut MpvEvent;
type FnWakeup = unsafe extern "C" fn(*mut MpvHandle);

/// Dynamically loaded function table for `libmpv-2.dll` (zero RAM cost until first video opens).
pub struct MpvLib {
    _library: Library,
    pub loaded_path: PathBuf,
    pub mpv_client_api_version: FnApiVersion,
    pub mpv_error_string: FnErrorString,
    pub mpv_free: FnFree,
    pub mpv_create: FnCreate,
    pub mpv_initialize: FnInitialize,
    pub mpv_terminate_destroy: FnTerminateDestroy,
    pub mpv_set_option: FnSetOption,
    pub mpv_set_option_string: FnSetOptionString,
    pub mpv_set_property: FnSetProperty,
    pub mpv_set_property_string: FnSetPropertyString,
    pub mpv_get_property: FnGetProperty,
    pub mpv_get_property_string: FnGetPropertyString,
    pub mpv_command: FnCommand,
    pub mpv_observe_property: FnObserveProperty,
    pub mpv_wait_event: FnWaitEvent,
    pub mpv_wakeup: FnWakeup,
}

// SAFETY: `Library` and resolved C function pointers from `libmpv-2.dll` are process-global
// code/handle references safe to share across threads.
unsafe impl Send for MpvLib {}
// SAFETY: Read-only function pointer dispatch table.
unsafe impl Sync for MpvLib {}

fn candidate_dll_paths() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    // Explicit absolute override (never accepts relative CWD paths to prevent DLL hijacking).
    if let Ok(explicit) = std::env::var("AEGISLITE_LIBMPV_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.is_absolute() {
            candidates.push(p);
        }
    }
    // Strictly anchor DLL lookup to the executable's own directory tree (never `current_dir` or bare `PATH`).
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent();
        for _ in 0..5 {
            if let Some(d) = dir {
                candidates.push(d.join("libmpv-2.dll"));
                candidates.push(d.join("vendor").join("mpv").join("libmpv-2.dll"));
                dir = d.parent();
            }
        }
    }
    candidates
}

fn load_symbol<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, FfiError> {
    // SAFETY: Caller ensures `T` matches the exact C signature exported by `libmpv-2.dll`.
    let sym: Symbol<'_, T> = unsafe {
        lib.get(name)
            .map_err(|e| FfiError::Symbol(format!("{}: {e}", String::from_utf8_lossy(name))))?
    };
    Ok(*sym)
}

impl MpvLib {
    pub fn load() -> Result<Self, FfiError> {
        let mut last_err = String::new();
        for path in candidate_dll_paths() {
            if path.is_absolute() && !path.exists() {
                continue;
            }
            // SAFETY: Loading trusted `libmpv-2.dll` from local application/vendor paths or PATH.
            match unsafe { Library::new(&path) } {
                Ok(lib) => return Self::from_library(lib, path),
                Err(e) => {
                    last_err = format!("{}: {e}", path.display());
                }
            }
        }
        Err(FfiError::DllLoad(last_err))
    }

    pub fn load_from(path: &Path) -> Result<Self, FfiError> {
        // SAFETY: Loading explicit user/caller-provided `libmpv-2.dll` path.
        let lib = unsafe { Library::new(path) }
            .map_err(|e| FfiError::DllLoad(format!("{}: {e}", path.display())))?;
        Self::from_library(lib, path.to_path_buf())
    }

    fn from_library(lib: Library, loaded_path: PathBuf) -> Result<Self, FfiError> {
        Ok(Self {
            mpv_client_api_version: load_symbol(&lib, b"mpv_client_api_version\0")?,
            mpv_error_string: load_symbol(&lib, b"mpv_error_string\0")?,
            mpv_free: load_symbol(&lib, b"mpv_free\0")?,
            mpv_create: load_symbol(&lib, b"mpv_create\0")?,
            mpv_initialize: load_symbol(&lib, b"mpv_initialize\0")?,
            mpv_terminate_destroy: load_symbol(&lib, b"mpv_terminate_destroy\0")?,
            mpv_set_option: load_symbol(&lib, b"mpv_set_option\0")?,
            mpv_set_option_string: load_symbol(&lib, b"mpv_set_option_string\0")?,
            mpv_set_property: load_symbol(&lib, b"mpv_set_property\0")?,
            mpv_set_property_string: load_symbol(&lib, b"mpv_set_property_string\0")?,
            mpv_get_property: load_symbol(&lib, b"mpv_get_property\0")?,
            mpv_get_property_string: load_symbol(&lib, b"mpv_get_property_string\0")?,
            mpv_command: load_symbol(&lib, b"mpv_command\0")?,
            mpv_observe_property: load_symbol(&lib, b"mpv_observe_property\0")?,
            mpv_wait_event: load_symbol(&lib, b"mpv_wait_event\0")?,
            mpv_wakeup: load_symbol(&lib, b"mpv_wakeup\0")?,
            _library: lib,
            loaded_path,
        })
    }

    pub fn error_message(&self, code: c_int) -> String {
        // SAFETY: `mpv_error_string` always returns a valid static C string pointer.
        let ptr = unsafe { (self.mpv_error_string)(code) };
        if ptr.is_null() {
            return format!("mpv error {code}");
        }
        // SAFETY: Pointer returned by `mpv_error_string` is static NUL-terminated UTF-8/ASCII.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dll_search_paths_are_strictly_absolute_to_prevent_cwd_hijacking() {
        let paths = candidate_dll_paths();
        assert!(!paths.is_empty());
        for p in &paths {
            assert!(
                p.is_absolute(),
                "DLL candidate must be absolute (no CWD/PATH hijack): {}",
                p.display()
            );
        }
    }
}
