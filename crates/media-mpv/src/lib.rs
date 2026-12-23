#![allow(unsafe_code)]
//! Dynamic FFI wrapper around `libmpv-2.dll` (FFmpeg) providing hardware-accelerated
//! multi-format video playback (MP4, MKV, AVI, WebM, AV1, HEVC, HLS, DASH) and native Windows PiP.

pub mod ffi;
pub mod pip;
pub mod player;

pub use pip::{PipWindow, WM_AEGIS_PIP_CLOSED};
pub use player::{MpvError, MpvPlayer, TrackEntry, TrackKind, VideoConfig, VideoTelemetry};
