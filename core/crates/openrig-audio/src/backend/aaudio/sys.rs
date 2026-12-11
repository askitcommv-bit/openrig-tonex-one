//! The part of the NDK's AAudio C API (`libaaudio.so`, API 26+) this backend uses. Hand-written
//! like the Core Audio bindings next door: a few dozen functions, no bindgen, no crate whose
//! `Drop` could panic on a stream the USB unplug already broke.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

#[repr(C)]
pub struct AAudioStreamBuilder {
    _private: [u8; 0],
}

#[repr(C)]
pub struct AAudioStream {
    _private: [u8; 0],
}

pub type aaudio_result_t = i32;

pub const AAUDIO_OK: aaudio_result_t = 0;
pub const AAUDIO_UNSPECIFIED: i32 = 0;
pub const AAUDIO_ERROR_DISCONNECTED: aaudio_result_t = -899;
pub const AAUDIO_ERROR_TIMEOUT: aaudio_result_t = -885;

pub const AAUDIO_DIRECTION_OUTPUT: i32 = 0;
pub const AAUDIO_DIRECTION_INPUT: i32 = 1;

pub const AAUDIO_FORMAT_PCM_I16: i32 = 1;
pub const AAUDIO_FORMAT_PCM_FLOAT: i32 = 2;

pub const AAUDIO_SHARING_MODE_EXCLUSIVE: i32 = 0;
pub const AAUDIO_SHARING_MODE_SHARED: i32 = 1;

pub const AAUDIO_PERFORMANCE_MODE_NONE: i32 = 10;
pub const AAUDIO_PERFORMANCE_MODE_LOW_LATENCY: i32 = 12;

pub const AAUDIO_USAGE_MEDIA: i32 = 1;
pub const AAUDIO_CONTENT_TYPE_MUSIC: i32 = 2;
pub const AAUDIO_INPUT_PRESET_UNPROCESSED: i32 = 9;
/// API 29: capture tuned for live performance (low latency, no effects).
pub const AAUDIO_INPUT_PRESET_VOICE_PERFORMANCE: i32 = 10;

pub const AAUDIO_STREAM_STATE_DISCONNECTED: i32 = 13;

pub const AAUDIO_CALLBACK_RESULT_CONTINUE: i32 = 0;

pub const CLOCK_MONOTONIC: i32 = 1;

pub type AAudioStream_dataCallback =
    unsafe extern "C" fn(stream: *mut AAudioStream, user: *mut c_void, audio: *mut c_void, frames: i32) -> i32;
pub type AAudioStream_errorCallback =
    unsafe extern "C" fn(stream: *mut AAudioStream, user: *mut c_void, error: aaudio_result_t);

#[link(name = "aaudio")]
extern "C" {
    pub fn AAudio_createStreamBuilder(builder: *mut *mut AAudioStreamBuilder) -> aaudio_result_t;
    pub fn AAudio_convertResultToText(result: aaudio_result_t) -> *const c_char;

    pub fn AAudioStreamBuilder_setDeviceId(b: *mut AAudioStreamBuilder, device_id: i32);
    pub fn AAudioStreamBuilder_setDirection(b: *mut AAudioStreamBuilder, direction: i32);
    pub fn AAudioStreamBuilder_setSampleRate(b: *mut AAudioStreamBuilder, rate: i32);
    pub fn AAudioStreamBuilder_setChannelCount(b: *mut AAudioStreamBuilder, channels: i32);
    pub fn AAudioStreamBuilder_setFormat(b: *mut AAudioStreamBuilder, format: i32);
    pub fn AAudioStreamBuilder_setSharingMode(b: *mut AAudioStreamBuilder, mode: i32);
    pub fn AAudioStreamBuilder_setPerformanceMode(b: *mut AAudioStreamBuilder, mode: i32);
    pub fn AAudioStreamBuilder_setUsage(b: *mut AAudioStreamBuilder, usage: i32);
    pub fn AAudioStreamBuilder_setContentType(b: *mut AAudioStreamBuilder, content: i32);
    pub fn AAudioStreamBuilder_setInputPreset(b: *mut AAudioStreamBuilder, preset: i32);
    pub fn AAudioStreamBuilder_setDataCallback(
        b: *mut AAudioStreamBuilder,
        callback: Option<AAudioStream_dataCallback>,
        user: *mut c_void,
    );
    pub fn AAudioStreamBuilder_setErrorCallback(
        b: *mut AAudioStreamBuilder,
        callback: Option<AAudioStream_errorCallback>,
        user: *mut c_void,
    );
    pub fn AAudioStreamBuilder_openStream(b: *mut AAudioStreamBuilder, stream: *mut *mut AAudioStream) -> aaudio_result_t;
    pub fn AAudioStreamBuilder_delete(b: *mut AAudioStreamBuilder) -> aaudio_result_t;

    pub fn AAudioStream_close(s: *mut AAudioStream) -> aaudio_result_t;
    pub fn AAudioStream_requestStart(s: *mut AAudioStream) -> aaudio_result_t;
    pub fn AAudioStream_requestStop(s: *mut AAudioStream) -> aaudio_result_t;
    pub fn AAudioStream_getState(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getDeviceId(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getSampleRate(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getChannelCount(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getFormat(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getSharingMode(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getPerformanceMode(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getFramesPerBurst(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getBufferSizeInFrames(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_setBufferSizeInFrames(s: *mut AAudioStream, frames: i32) -> aaudio_result_t;
    pub fn AAudioStream_getBufferCapacityInFrames(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getXRunCount(s: *mut AAudioStream) -> i32;
    pub fn AAudioStream_getFramesWritten(s: *mut AAudioStream) -> i64;
    pub fn AAudioStream_getFramesRead(s: *mut AAudioStream) -> i64;
    pub fn AAudioStream_getTimestamp(
        s: *mut AAudioStream,
        clockid: i32,
        frame_position: *mut i64,
        time_nanoseconds: *mut i64,
    ) -> aaudio_result_t;
}

/// AAudio's own text for a result code ("AAUDIO_ERROR_DISCONNECTED").
pub fn result_text(r: aaudio_result_t) -> String {
    // SAFETY: returns a static C string for any code.
    let p = unsafe { AAudio_convertResultToText(r) };
    if p.is_null() {
        return format!("AAudio error {r}");
    }
    // SAFETY: non-null, NUL-terminated, static.
    unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
}
