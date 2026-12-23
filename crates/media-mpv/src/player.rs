use crate::ffi::{
    FfiError, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED, MPV_EVENT_NONE,
    MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE, MPV_EVENT_SHUTDOWN,
    MPV_EVENT_VIDEO_RECONFIG, MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG, MPV_FORMAT_INT64,
    MPV_FORMAT_STRING, MpvEventEndFile, MpvEventProperty, MpvHandle, MpvLib,
};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MpvError {
    #[error("libmpv FFI error: {0}")]
    Ffi(#[from] FfiError),
    #[error("Failed creating mpv instance")]
    CreateFailed,
    #[error("mpv API error ({code}): {msg}")]
    Api { code: i32, msg: String },
    #[error("Invalid UTF-8/interior-NUL argument: {0}")]
    Nul(#[from] std::ffi::NulError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Video,
    Audio,
    Sub,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackEntry {
    pub id: i64,
    pub kind: TrackKind,
    pub title: String,
    pub lang: String,
    pub codec: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VideoTelemetry {
    pub file_loaded: bool,
    pub eof_reached: bool,
    pub last_error: Option<String>,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    pub video_codec: String,
    pub audio_codec: String,
    pub width: i64,
    pub height: i64,
    pub hwdec_current: String,
    pub fps: f64,
    pub dropped_frames: i64,
    pub av_sync_ms: f64,
    pub sub_delay_secs: f64,
    pub audio_delay_secs: f64,
    pub tracks: Vec<TrackEntry>,
}

#[derive(Debug, Clone)]
pub struct VideoConfig {
    pub hwdec: String,
    pub demuxer_max_mb: u32,
    pub proxy_url: Option<String>,
    pub headless: bool,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            hwdec: "d3d11va,d3d11va-copy,dxva2,auto".to_string(),
            demuxer_max_mb: 32,
            proxy_url: None,
            headless: false,
        }
    }
}

struct SendHandle(*mut MpvHandle);
// SAFETY: mpv client API serializes operations behind an internal core lock;
// `mpv_wait_event` is exclusively invoked by the single dedicated event thread.
unsafe impl Send for SendHandle {}
// SAFETY: Synchronized access via `Arc` + `MpvPlayer` lifecycle guarantees.
unsafe impl Sync for SendHandle {}

pub struct MpvPlayer {
    lib: Arc<MpvLib>,
    handle: Arc<SendHandle>,
    telemetry: Arc<Mutex<VideoTelemetry>>,
    stop_flag: Arc<AtomicBool>,
    event_thread: Option<JoinHandle<()>>,
}

struct RawMpvGuard<'a> {
    lib: &'a MpvLib,
    raw: *mut MpvHandle,
    active: bool,
}

impl<'a> RawMpvGuard<'a> {
    fn new(lib: &'a MpvLib, raw: *mut MpvHandle) -> Self {
        Self {
            lib,
            raw,
            active: true,
        }
    }

    fn defuse(mut self) -> *mut MpvHandle {
        self.active = false;
        self.raw
    }
}

impl Drop for RawMpvGuard<'_> {
    fn drop(&mut self) {
        if self.active && !self.raw.is_null() {
            // SAFETY: Destroys uninitialized/failed mpv handle on early error return.
            unsafe { (self.lib.mpv_terminate_destroy)(self.raw) };
        }
    }
}

impl MpvPlayer {
    pub fn open(wid_hwnd: Option<isize>, cfg: &VideoConfig) -> Result<Self, MpvError> {
        let lib = Arc::new(MpvLib::load()?);

        // SAFETY: `mpv_create()` initializes an unconfigured mpv handle.
        let raw = unsafe { (lib.mpv_create)() };
        if raw.is_null() {
            return Err(MpvError::CreateFailed);
        }
        // Ensures `raw` is always freed if any option setup or `mpv_initialize` returns early.
        let guard = RawMpvGuard::new(&lib, raw);

        let set_opt = |name: &str, val: &str| -> Result<(), MpvError> {
            let k = CString::new(name)?;
            let v = CString::new(val)?;
            // SAFETY: `raw` is a valid uninitialized mpv handle and C strings are NUL-terminated.
            let rc = unsafe { (lib.mpv_set_option_string)(raw, k.as_ptr(), v.as_ptr()) };
            if rc < 0 {
                tracing::debug!(
                    "mpv_set_option_string({name}={val}) -> {}",
                    lib.error_message(rc)
                );
            }
            Ok(())
        };

        if let Some(hwnd) = wid_hwnd {
            let mut wid_i64 = hwnd as i64;
            let k = CString::new("wid")?;
            // SAFETY: `wid_i64` is a valid `i64` pointer/handle matching `MPV_FORMAT_INT64`.
            let rc = unsafe {
                (lib.mpv_set_option)(
                    raw,
                    k.as_ptr(),
                    MPV_FORMAT_INT64,
                    (&raw mut wid_i64).cast::<c_void>(),
                )
            };
            if rc < 0 {
                return Err(MpvError::Api {
                    code: rc,
                    msg: lib.error_message(rc),
                });
            }
            set_opt("vo", "gpu")?;
            set_opt("gpu-api", "d3d11")?;
            set_opt("hwdec", &cfg.hwdec)?;
        } else if cfg.headless {
            set_opt("vo", "null")?;
            set_opt("ao", "null")?;
            set_opt("hwdec", "d3d11va-copy,dxva2-copy,auto")?;
        } else {
            set_opt("vo", "gpu")?;
            set_opt("gpu-api", "d3d11")?;
            set_opt("hwdec", &cfg.hwdec)?;
        }

        // Strict RAM cap & privacy-safe media defaults
        let max_mb = cfg.demuxer_max_mb.clamp(8, 128);
        let back_mb = (max_mb / 2).max(4);
        set_opt("demuxer-max-bytes", &format!("{max_mb}MiB"))?;
        set_opt("demuxer-max-back-bytes", &format!("{back_mb}MiB"))?;
        set_opt("cache", "yes")?;
        set_opt("osc", "no")?;
        set_opt("osd-level", "0")?;
        set_opt("keep-open", "yes")?;
        set_opt("audio-pitch-correction", "yes")?;
        set_opt("ytdl", "no")?;
        set_opt("config", "no")?;
        set_opt("load-scripts", "no")?;
        set_opt("input-default-bindings", "no")?;

        if let Some(proxy) = &cfg.proxy_url {
            set_opt("http-proxy", proxy)?;
        }

        // SAFETY: All pre-init options are configured; initialize mpv core.
        let rc = unsafe { (lib.mpv_initialize)(raw) };
        if rc < 0 {
            return Err(MpvError::Api {
                code: rc,
                msg: lib.error_message(rc),
            });
        }

        let raw = guard.defuse();
        let handle = Arc::new(SendHandle(raw));

        observe(&lib, raw, 1, "time-pos", MPV_FORMAT_DOUBLE);
        observe(&lib, raw, 2, "duration", MPV_FORMAT_DOUBLE);
        observe(&lib, raw, 3, "pause", MPV_FORMAT_FLAG);
        observe(&lib, raw, 4, "volume", MPV_FORMAT_DOUBLE);
        observe(&lib, raw, 5, "mute", MPV_FORMAT_FLAG);
        observe(&lib, raw, 6, "speed", MPV_FORMAT_DOUBLE);
        observe(&lib, raw, 7, "video-codec", MPV_FORMAT_STRING);
        observe(&lib, raw, 8, "audio-codec-name", MPV_FORMAT_STRING);
        observe(&lib, raw, 9, "hwdec-current", MPV_FORMAT_STRING);
        observe(&lib, raw, 10, "width", MPV_FORMAT_INT64);
        observe(&lib, raw, 11, "height", MPV_FORMAT_INT64);
        observe(&lib, raw, 12, "estimated-vf-fps", MPV_FORMAT_DOUBLE);
        observe(&lib, raw, 13, "frame-drop-count", MPV_FORMAT_INT64);
        observe(&lib, raw, 14, "track-list", MPV_FORMAT_STRING);
        observe(&lib, raw, 15, "sub-delay", MPV_FORMAT_DOUBLE);
        observe(&lib, raw, 16, "audio-delay", MPV_FORMAT_DOUBLE);

        let telemetry = Arc::new(Mutex::new(VideoTelemetry {
            volume: 100.0,
            speed: 1.0,
            ..Default::default()
        }));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let lib_bg = Arc::clone(&lib);
        let handle_bg = Arc::clone(&handle);
        let tel_bg = Arc::clone(&telemetry);
        let stop_bg = Arc::clone(&stop_flag);

        let event_thread = std::thread::Builder::new()
            .name("aegis-mpv-events".to_string())
            .spawn(move || {
                event_loop(&lib_bg, handle_bg.0, &tel_bg, &stop_bg);
            })
            .ok();

        Ok(Self {
            lib,
            handle,
            telemetry,
            stop_flag,
            event_thread,
        })
    }

    pub fn loaded_dll_path(&self) -> &Path {
        &self.lib.loaded_path
    }

    pub fn telemetry(&self) -> VideoTelemetry {
        self.telemetry.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn load_media(&self, source: &str) -> Result<(), MpvError> {
        if let Ok(mut t) = self.telemetry.lock() {
            t.file_loaded = false;
            t.eof_reached = false;
            t.last_error = None;
        }
        self.command(&["loadfile", source, "replace"])
    }

    pub fn toggle_pause(&self) -> Result<(), MpvError> {
        self.command(&["cycle", "pause"])
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), MpvError> {
        self.set_flag("pause", paused)
    }

    pub fn seek_relative(&self, seconds: f64) -> Result<(), MpvError> {
        let s = format!("{seconds:.2}");
        self.command(&["seek", &s, "relative"])
    }

    pub fn seek_absolute(&self, seconds: f64) -> Result<(), MpvError> {
        let s = format!("{:.2}", seconds.max(0.0));
        self.command(&["seek", &s, "absolute"])
    }

    pub fn set_volume(&self, volume: f64) -> Result<(), MpvError> {
        self.set_double("volume", volume.clamp(0.0, 150.0))
    }

    pub fn toggle_mute(&self) -> Result<(), MpvError> {
        self.command(&["cycle", "mute"])
    }

    pub fn set_speed(&self, speed: f64) -> Result<(), MpvError> {
        self.set_double("speed", speed.clamp(0.25, 4.0))
    }

    pub fn select_audio_track(&self, id: i64) -> Result<(), MpvError> {
        self.set_string("aid", &id.to_string())
    }

    pub fn select_subtitle_track(&self, id: Option<i64>) -> Result<(), MpvError> {
        match id {
            Some(i) => self.set_string("sid", &i.to_string()),
            None => self.set_string("sid", "no"),
        }
    }

    pub fn add_external_subtitle(&self, path: &Path) -> Result<(), MpvError> {
        let s = path.to_string_lossy();
        self.command(&["sub-add", &s, "select"])
    }

    pub fn set_sub_delay(&self, secs: f64) -> Result<(), MpvError> {
        self.set_double("sub-delay", secs)
    }

    pub fn set_audio_delay(&self, secs: f64) -> Result<(), MpvError> {
        self.set_double("audio-delay", secs)
    }

    pub fn set_aspect_ratio(&self, ratio: &str) -> Result<(), MpvError> {
        self.set_string("video-aspect-override", ratio)
    }

    pub fn screenshot_png(&self, dest: &Path) -> Result<(), MpvError> {
        let s = dest.to_string_lossy();
        self.command(&["screenshot-to-file", &s, "subtitles"])
    }

    /// Refreshes metadata directly via `mpv_get_property` (useful right after load in tests).
    pub fn refresh_diagnostics_now(&self) {
        let mut tel = self.telemetry();
        if let Some(s) = get_string_prop(&self.lib, self.handle.0, "video-codec") {
            tel.video_codec = s;
        }
        if let Some(s) = get_string_prop(&self.lib, self.handle.0, "audio-codec-name") {
            tel.audio_codec = s;
        }
        if let Some(s) = get_string_prop(&self.lib, self.handle.0, "hwdec-current") {
            tel.hwdec_current = s;
        }
        if let Some(d) = get_double_prop(&self.lib, self.handle.0, "duration") {
            tel.duration_secs = d;
        }
        if let Some(v) = get_i64_prop(&self.lib, self.handle.0, "width") {
            tel.width = v;
        }
        if let Some(v) = get_i64_prop(&self.lib, self.handle.0, "height") {
            tel.height = v;
        }
        if let Some(v) = get_double_prop(&self.lib, self.handle.0, "avsync") {
            tel.av_sync_ms = v * 1000.0;
        }
        if let Some(v) = get_double_prop(&self.lib, self.handle.0, "sub-delay") {
            tel.sub_delay_secs = v;
        }
        if let Some(v) = get_double_prop(&self.lib, self.handle.0, "audio-delay") {
            tel.audio_delay_secs = v;
        }
        if let Some(json) = get_string_prop(&self.lib, self.handle.0, "track-list") {
            tel.tracks = parse_tracks_json(&json);
        }
        if let Ok(mut g) = self.telemetry.lock() {
            *g = tel;
        }
    }

    fn command(&self, args: &[&str]) -> Result<(), MpvError> {
        let c_args: Vec<CString> = args
            .iter()
            .map(|&s| CString::new(s))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(null());
        // SAFETY: `ptrs` is a NULL-terminated array of valid C string pointers alive across call.
        let rc = unsafe { (self.lib.mpv_command)(self.handle.0, ptrs.as_mut_ptr()) };
        if rc < 0 {
            Err(MpvError::Api {
                code: rc,
                msg: self.lib.error_message(rc),
            })
        } else {
            Ok(())
        }
    }

    fn set_string(&self, name: &str, value: &str) -> Result<(), MpvError> {
        let k = CString::new(name)?;
        let v = CString::new(value)?;
        // SAFETY: Valid handle and NUL-terminated C strings.
        let rc =
            unsafe { (self.lib.mpv_set_property_string)(self.handle.0, k.as_ptr(), v.as_ptr()) };
        if rc < 0 {
            Err(MpvError::Api {
                code: rc,
                msg: self.lib.error_message(rc),
            })
        } else {
            Ok(())
        }
    }

    fn set_flag(&self, name: &str, value: bool) -> Result<(), MpvError> {
        let k = CString::new(name)?;
        let mut flag: c_int = if value { 1 } else { 0 };
        // SAFETY: `flag` points to valid `c_int` matching `MPV_FORMAT_FLAG`.
        let rc = unsafe {
            (self.lib.mpv_set_property)(
                self.handle.0,
                k.as_ptr(),
                MPV_FORMAT_FLAG,
                (&raw mut flag).cast(),
            )
        };
        if rc < 0 {
            Err(MpvError::Api {
                code: rc,
                msg: self.lib.error_message(rc),
            })
        } else {
            Ok(())
        }
    }

    fn set_double(&self, name: &str, value: f64) -> Result<(), MpvError> {
        let k = CString::new(name)?;
        let mut val = value;
        // SAFETY: `val` points to valid `f64` matching `MPV_FORMAT_DOUBLE`.
        let rc = unsafe {
            (self.lib.mpv_set_property)(
                self.handle.0,
                k.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&raw mut val).cast(),
            )
        };
        if rc < 0 {
            Err(MpvError::Api {
                code: rc,
                msg: self.lib.error_message(rc),
            })
        } else {
            Ok(())
        }
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        // SAFETY: `mpv_wakeup` is thread-safe and interrupts `mpv_wait_event` in the worker thread.
        unsafe { (self.lib.mpv_wakeup)(self.handle.0) };
        if let Some(th) = self.event_thread.take() {
            let _ = th.join();
        }
        // SAFETY: Event thread has joined; this handle is exclusively owned and destroyed once.
        unsafe { (self.lib.mpv_terminate_destroy)(self.handle.0) };
    }
}

fn observe(lib: &MpvLib, handle: *mut MpvHandle, id: u64, prop: &str, format: c_int) {
    if let Ok(c_prop) = CString::new(prop) {
        // SAFETY: Handle is initialized and `c_prop` is valid NUL-terminated ASCII/UTF-8.
        let _ = unsafe { (lib.mpv_observe_property)(handle, id, c_prop.as_ptr(), format) };
    }
}

fn get_string_prop(lib: &MpvLib, handle: *mut MpvHandle, prop: &str) -> Option<String> {
    let c_prop = CString::new(prop).ok()?;
    // SAFETY: Valid mpv handle and property string.
    let ptr = unsafe { (lib.mpv_get_property_string)(handle, c_prop.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is valid UTF-8 C string allocated by mpv, freed via `mpv_free`.
    let out = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: Release string returned by `mpv_get_property_string`.
    unsafe { (lib.mpv_free)(ptr.cast()) };
    Some(out)
}

fn get_double_prop(lib: &MpvLib, handle: *mut MpvHandle, prop: &str) -> Option<f64> {
    let c_prop = CString::new(prop).ok()?;
    let mut out = 0.0f64;
    // SAFETY: `out` matches `MPV_FORMAT_DOUBLE`.
    let rc = unsafe {
        (lib.mpv_get_property)(
            handle,
            c_prop.as_ptr(),
            MPV_FORMAT_DOUBLE,
            (&raw mut out).cast(),
        )
    };
    (rc >= 0).then_some(out)
}

fn get_i64_prop(lib: &MpvLib, handle: *mut MpvHandle, prop: &str) -> Option<i64> {
    let c_prop = CString::new(prop).ok()?;
    let mut out = 0i64;
    // SAFETY: `out` matches `MPV_FORMAT_INT64`.
    let rc = unsafe {
        (lib.mpv_get_property)(
            handle,
            c_prop.as_ptr(),
            MPV_FORMAT_INT64,
            (&raw mut out).cast(),
        )
    };
    (rc >= 0).then_some(out)
}

fn parse_tracks_json(json: &str) -> Vec<TrackEntry> {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|item| {
            let id = item.get("id")?.as_i64()?;
            let kind = match item.get("type")?.as_str()? {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "sub" => TrackKind::Sub,
                _ => return None,
            };
            Some(TrackEntry {
                id,
                kind,
                title: item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                lang: item
                    .get("lang")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                codec: item
                    .get("codec")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                selected: item
                    .get("selected")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            })
        })
        .collect()
}

fn event_loop(
    lib: &MpvLib,
    handle: *mut MpvHandle,
    tel: &Mutex<VideoTelemetry>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Acquire) {
        // SAFETY: Sole thread calling `mpv_wait_event` on this `mpv_handle`.
        let ev_ptr = unsafe { (lib.mpv_wait_event)(handle, 0.25) };
        if ev_ptr.is_null() {
            continue;
        }
        // SAFETY: `mpv_wait_event` returns a valid pointer until the next call/destroy.
        let ev = unsafe { &*ev_ptr };
        match ev.event_id {
            MPV_EVENT_NONE => {}
            MPV_EVENT_SHUTDOWN => break,
            MPV_EVENT_FILE_LOADED | MPV_EVENT_PLAYBACK_RESTART | MPV_EVENT_VIDEO_RECONFIG => {
                // Query mpv properties OUTSIDE the telemetry mutex to avoid blocking UI paint
                // and eliminate any lock-order inversion risk between `tel` and mpv's core lock.
                let video_codec = get_string_prop(lib, handle, "video-codec");
                let hwdec_current = get_string_prop(lib, handle, "hwdec-current");
                if let Ok(mut g) = tel.lock() {
                    if ev.event_id == MPV_EVENT_FILE_LOADED {
                        g.file_loaded = true;
                        g.eof_reached = false;
                    }
                    if let Some(s) = video_codec {
                        g.video_codec = s;
                    }
                    if let Some(s) = hwdec_current {
                        g.hwdec_current = s;
                    }
                }
            }
            MPV_EVENT_END_FILE => {
                if !ev.data.is_null() {
                    // SAFETY: `MPV_EVENT_END_FILE` carries `MpvEventEndFile` in `data`.
                    let end = unsafe { &*(ev.data.cast::<MpvEventEndFile>()) };
                    if let Ok(mut g) = tel.lock() {
                        if end.reason == 0 {
                            g.eof_reached = true;
                        } else if end.reason == 4 {
                            g.last_error = Some(lib.error_message(end.error));
                        }
                    }
                }
            }
            MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                // SAFETY: `MPV_EVENT_PROPERTY_CHANGE` carries `MpvEventProperty` in `data`.
                let prop = unsafe { &*(ev.data.cast::<MpvEventProperty>()) };
                if !prop.name.is_null() && !prop.data.is_null() {
                    // SAFETY: `prop.name` is valid C string for this event.
                    let name = unsafe { CStr::from_ptr(prop.name) }.to_string_lossy();
                    apply_property_change(tel, &name, prop.format, prop.data);
                }
            }
            _ => {}
        }
    }
}

fn apply_property_change(
    tel: &Mutex<VideoTelemetry>,
    name: &str,
    format: c_int,
    data: *mut c_void,
) {
    let Ok(mut g) = tel.lock() else {
        return;
    };
    match (name, format) {
        ("time-pos", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.position_secs = unsafe { *(data.cast::<f64>()) };
        }
        ("duration", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.duration_secs = unsafe { *(data.cast::<f64>()) };
        }
        ("volume", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.volume = unsafe { *(data.cast::<f64>()) };
        }
        ("speed", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.speed = unsafe { *(data.cast::<f64>()) };
        }
        ("estimated-vf-fps", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.fps = unsafe { *(data.cast::<f64>()) };
        }
        ("sub-delay", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.sub_delay_secs = unsafe { *(data.cast::<f64>()) };
        }
        ("audio-delay", MPV_FORMAT_DOUBLE) => {
            // SAFETY: `format == MPV_FORMAT_DOUBLE` guarantees `data` points to `f64`.
            g.audio_delay_secs = unsafe { *(data.cast::<f64>()) };
        }
        ("pause", MPV_FORMAT_FLAG) => {
            // SAFETY: `format == MPV_FORMAT_FLAG` guarantees `data` points to `c_int`.
            g.paused = unsafe { *(data.cast::<c_int>()) } != 0;
        }
        ("mute", MPV_FORMAT_FLAG) => {
            // SAFETY: `format == MPV_FORMAT_FLAG` guarantees `data` points to `c_int`.
            g.muted = unsafe { *(data.cast::<c_int>()) } != 0;
        }
        ("width", MPV_FORMAT_INT64) => {
            // SAFETY: `format == MPV_FORMAT_INT64` guarantees `data` points to `i64`.
            g.width = unsafe { *(data.cast::<i64>()) };
        }
        ("height", MPV_FORMAT_INT64) => {
            // SAFETY: `format == MPV_FORMAT_INT64` guarantees `data` points to `i64`.
            g.height = unsafe { *(data.cast::<i64>()) };
        }
        ("frame-drop-count", MPV_FORMAT_INT64) => {
            // SAFETY: `format == MPV_FORMAT_INT64` guarantees `data` points to `i64`.
            g.dropped_frames = unsafe { *(data.cast::<i64>()) };
        }
        (
            "video-codec" | "audio-codec-name" | "hwdec-current" | "track-list",
            MPV_FORMAT_STRING,
        ) => {
            // SAFETY: `format == MPV_FORMAT_STRING` guarantees `data` points to `char*`.
            let c_ptr = unsafe { *(data.cast::<*const c_char>()) };
            if !c_ptr.is_null() {
                // SAFETY: Valid NUL-terminated UTF-8 string for event lifetime.
                let s = unsafe { CStr::from_ptr(c_ptr) }
                    .to_string_lossy()
                    .into_owned();
                match name {
                    "video-codec" => g.video_codec = s,
                    "audio-codec-name" => g.audio_codec = s,
                    "hwdec-current" => g.hwdec_current = s,
                    "track-list" => g.tracks = parse_tracks_json(&s),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires vendor/mpv/libmpv-2.dll (run scripts/fetch-deps.ps1)"]
    fn loads_libmpv_dll_and_reads_api_version() {
        let lib = MpvLib::load().expect("vendor/mpv/libmpv-2.dll must load");
        // SAFETY: Pure version query function.
        let ver = unsafe { (lib.mpv_client_api_version)() };
        assert!(ver >= (2 << 16), "unexpected mpv API version {ver:#x}");
    }

    #[test]
    fn parses_mpv_track_list_json_cleanly() {
        let sample = r#"[
            {"id": 1, "type": "video", "codec": "hevc", "selected": true},
            {"id": 2, "type": "audio", "lang": "fr", "title": "VF", "codec": "opus", "selected": true},
            {"id": 3, "type": "sub", "lang": "en", "title": "English", "codec": "subrip", "selected": false},
            {"id": 4, "type": "unknown"}
        ]"#;
        let tracks = parse_tracks_json(sample);
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].kind, TrackKind::Video);
        assert_eq!(tracks[1].kind, TrackKind::Audio);
        assert_eq!(tracks[1].lang, "fr");
        assert_eq!(tracks[2].kind, TrackKind::Sub);
        assert!(!tracks[2].selected);
        assert!(parse_tracks_json("invalid json").is_empty());
    }
}
