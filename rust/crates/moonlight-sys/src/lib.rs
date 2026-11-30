//! Raw bindings to the parts of moonlight-common-c (`Limelight.h`) and
//! libopus that zerodeck's stream client uses. Layouts mirror the C headers
//! at the pinned submodule commit; check them when bumping it.
//!
//! The C library is only built for the device (aarch64 Linux). Elsewhere
//! [`AVAILABLE`] is false and none of the `extern` functions may be called.

#![allow(non_camel_case_types, non_snake_case, clippy::upper_case_acronyms)]

use libc::{c_char, c_int, c_short, c_uchar, c_uint, c_void};

/// Whether the C library is linked into this build.
pub const AVAILABLE: bool = cfg!(moonlight);

pub const STREAM_CFG_LOCAL: c_int = 0;
pub const STREAM_CFG_REMOTE: c_int = 1;
pub const STREAM_CFG_AUTO: c_int = 2;

pub const COLORSPACE_REC_601: c_int = 0;
pub const COLORSPACE_REC_709: c_int = 1;
pub const COLOR_RANGE_LIMITED: c_int = 0;
pub const COLOR_RANGE_FULL: c_int = 1;

pub const ENCFLG_NONE: c_int = 0;
pub const ENCFLG_AUDIO: c_int = 1;
pub const ENCFLG_VIDEO: c_int = 2;
pub const ENCFLG_ALL: c_int = -1;

pub const BUFFER_TYPE_PICDATA: c_int = 0;
pub const BUFFER_TYPE_SPS: c_int = 1;
pub const BUFFER_TYPE_PPS: c_int = 2;
pub const BUFFER_TYPE_VPS: c_int = 3;

pub const FRAME_TYPE_PFRAME: c_int = 0;
pub const FRAME_TYPE_IDR: c_int = 1;

pub const VIDEO_FORMAT_H264: c_int = 0x0001;

pub const SCM_H264: c_int = 0x0000_0001;

pub const AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT: usize = 8;

/// `MAKE_AUDIO_CONFIGURATION(channelCount, channelMask)`.
pub const fn make_audio_configuration(channels: c_int, mask: c_int) -> c_int {
    (mask << 16) | (channels << 8) | 0xCA
}
pub const AUDIO_CONFIGURATION_STEREO: c_int = make_audio_configuration(2, 0x3);

pub const CAPABILITY_DIRECT_SUBMIT: c_int = 0x1;
pub const CAPABILITY_SLOW_OPUS_DECODER: c_int = 0x8;

pub const DR_OK: c_int = 0;
pub const DR_NEED_IDR: c_int = -1;

pub const STAGE_NONE: c_int = 0;
pub const STAGE_MAX: c_int = 12;

pub const ML_ERROR_GRACEFUL_TERMINATION: c_int = 0;
pub const ML_ERROR_NO_VIDEO_TRAFFIC: c_int = -100;
pub const ML_ERROR_NO_VIDEO_FRAME: c_int = -101;
pub const ML_ERROR_UNEXPECTED_EARLY_TERMINATION: c_int = -102;
pub const ML_ERROR_PROTECTED_CONTENT: c_int = -103;

pub const CONN_STATUS_OKAY: c_int = 0;
pub const CONN_STATUS_POOR: c_int = 1;

pub const KEY_ACTION_DOWN: c_char = 0x03;
pub const KEY_ACTION_UP: c_char = 0x04;
pub const MODIFIER_SHIFT: c_char = 0x01;
pub const MODIFIER_CTRL: c_char = 0x02;
pub const MODIFIER_ALT: c_char = 0x04;
pub const MODIFIER_META: c_char = 0x08;

pub const BUTTON_ACTION_PRESS: c_char = 0x07;
pub const BUTTON_ACTION_RELEASE: c_char = 0x08;
pub const BUTTON_LEFT: c_int = 0x01;
pub const BUTTON_MIDDLE: c_int = 0x02;
pub const BUTTON_RIGHT: c_int = 0x03;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct STREAM_CONFIGURATION {
    pub width: c_int,
    pub height: c_int,
    pub fps: c_int,
    pub bitrate: c_int,
    pub packetSize: c_int,
    pub streamingRemotely: c_int,
    pub audioConfiguration: c_int,
    pub supportedVideoFormats: c_int,
    pub clientRefreshRateX100: c_int,
    pub colorSpace: c_int,
    pub colorRange: c_int,
    pub encryptionFlags: c_int,
    pub remoteInputAesKey: [c_char; 16],
    pub remoteInputAesIv: [c_char; 16],
}

#[repr(C)]
pub struct LENTRY {
    pub next: *mut LENTRY,
    pub data: *mut c_char,
    pub length: c_int,
    pub bufferType: c_int,
}

#[repr(C)]
pub struct DECODE_UNIT {
    pub frameNumber: c_int,
    pub frameType: c_int,
    pub frameHostProcessingLatency: u16,
    pub receiveTimeUs: u64,
    pub enqueueTimeUs: u64,
    pub presentationTimeUs: u64,
    pub rtpTimestamp: u32,
    pub fullLength: c_int,
    pub bufferList: *mut LENTRY,
    pub hdrActive: bool,
    pub colorspace: u8,
}

pub type DecoderRendererSetup =
    Option<unsafe extern "C" fn(c_int, c_int, c_int, c_int, *mut c_void, c_int) -> c_int>;
pub type Void0 = Option<unsafe extern "C" fn()>;
pub type DecoderRendererSubmitDecodeUnit = Option<unsafe extern "C" fn(*mut DECODE_UNIT) -> c_int>;

#[repr(C)]
pub struct DECODER_RENDERER_CALLBACKS {
    pub setup: DecoderRendererSetup,
    pub start: Void0,
    pub stop: Void0,
    pub cleanup: Void0,
    pub submitDecodeUnit: DecoderRendererSubmitDecodeUnit,
    pub capabilities: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OPUS_MULTISTREAM_CONFIGURATION {
    pub sampleRate: c_int,
    pub channelCount: c_int,
    pub streams: c_int,
    pub coupledStreams: c_int,
    pub samplesPerFrame: c_int,
    pub mapping: [c_uchar; AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT],
}

pub type AudioRendererInit = Option<
    unsafe extern "C" fn(c_int, *const OPUS_MULTISTREAM_CONFIGURATION, *mut c_void, c_int) -> c_int,
>;
pub type AudioRendererDecodeAndPlaySample = Option<unsafe extern "C" fn(*mut c_char, c_int)>;

#[repr(C)]
pub struct AUDIO_RENDERER_CALLBACKS {
    pub init: AudioRendererInit,
    pub start: Void0,
    pub stop: Void0,
    pub cleanup: Void0,
    pub decodeAndPlaySample: AudioRendererDecodeAndPlaySample,
    pub capabilities: c_int,
}

#[repr(C)]
pub struct CONNECTION_LISTENER_CALLBACKS {
    pub stageStarting: Option<unsafe extern "C" fn(c_int)>,
    pub stageComplete: Option<unsafe extern "C" fn(c_int)>,
    pub stageFailed: Option<unsafe extern "C" fn(c_int, c_int)>,
    pub connectionStarted: Void0,
    pub connectionTerminated: Option<unsafe extern "C" fn(c_int)>,
    /// Variadic in C: point it at [`zerodeck_moonlight_log_shim`], which
    /// formats the line and calls `zerodeck_moonlight_log(const char*)`, a
    /// function the program using this crate must export.
    pub logMessage: Option<unsafe extern "C" fn(*const c_char)>,
    pub rumble: Option<unsafe extern "C" fn(u16, u16, u16)>,
    pub connectionStatusUpdate: Option<unsafe extern "C" fn(c_int)>,
    pub setHdrMode: Option<unsafe extern "C" fn(bool)>,
    pub rumbleTriggers: Option<unsafe extern "C" fn(u16, u16, u16)>,
    pub setMotionEventState: Option<unsafe extern "C" fn(u16, u8, u16)>,
    pub setControllerLED: Option<unsafe extern "C" fn(u16, u8, u8, u8)>,
    pub setAdaptiveTriggers: Option<unsafe extern "C" fn(u16, u8, u8, u8, *mut u8, *mut u8)>,
}

#[repr(C)]
pub struct SERVER_INFORMATION {
    pub address: *const c_char,
    pub serverInfoAppVersion: *const c_char,
    pub serverInfoGfeVersion: *const c_char,
    pub rtspSessionUrl: *const c_char,
    pub serverCodecModeSupport: c_int,
}

unsafe extern "C" {
    pub fn LiInitializeStreamConfiguration(c: *mut STREAM_CONFIGURATION);
    pub fn LiInitializeVideoCallbacks(c: *mut DECODER_RENDERER_CALLBACKS);
    pub fn LiInitializeAudioCallbacks(c: *mut AUDIO_RENDERER_CALLBACKS);
    pub fn LiInitializeConnectionCallbacks(c: *mut CONNECTION_LISTENER_CALLBACKS);
    pub fn LiInitializeServerInformation(s: *mut SERVER_INFORMATION);
    pub fn LiStartConnection(
        server: *mut SERVER_INFORMATION,
        stream: *mut STREAM_CONFIGURATION,
        cl: *mut CONNECTION_LISTENER_CALLBACKS,
        dr: *mut DECODER_RENDERER_CALLBACKS,
        ar: *mut AUDIO_RENDERER_CALLBACKS,
        render_context: *mut c_void,
        dr_flags: c_int,
        audio_context: *mut c_void,
        ar_flags: c_int,
    ) -> c_int;
    /// Extra `/launch` query parameters for Sunshine (`&corever=1`).
    pub fn LiGetLaunchUrlQueryParameters() -> *const c_char;
    pub fn LiStopConnection();
    pub fn LiInterruptConnection();
    pub fn LiGetStageName(stage: c_int) -> *const c_char;
    pub fn LiRequestIdrFrame();
    pub fn LiGetMicroseconds() -> u64;
    pub fn LiGetEstimatedRttInfo(rtt: *mut u32, variance: *mut u32) -> bool;
    pub fn LiSendMousePositionEvent(x: i16, y: i16, width: i16, height: i16) -> c_int;
    pub fn LiSendMouseMoveEvent(dx: c_short, dy: c_short) -> c_int;
    pub fn LiSendMouseButtonEvent(action: c_char, button: c_int) -> c_int;
    pub fn LiSendKeyboardEvent(key: c_short, action: c_char, modifiers: c_char) -> c_int;
    pub fn LiSendUtf8TextEvent(text: *const c_char, length: c_uint) -> c_int;
    pub fn LiSendScrollEvent(clicks: i8) -> c_int;
    pub fn LiSendHighResHScrollEvent(amount: c_short) -> c_int;
    pub fn LiSendHighResScrollEvent(amount: c_short) -> c_int;

    /// See [`CONNECTION_LISTENER_CALLBACKS::logMessage`].
    pub fn zerodeck_moonlight_log_shim(line: *const c_char);
}

/// libopus multistream decoding (linked alongside moonlight-common-c).
pub enum OpusMSDecoder {}

pub const OPUS_OK: c_int = 0;

unsafe extern "C" {
    pub fn opus_multistream_decoder_create(
        rate: i32,
        channels: c_int,
        streams: c_int,
        coupled: c_int,
        mapping: *const c_uchar,
        error: *mut c_int,
    ) -> *mut OpusMSDecoder;
    pub fn opus_multistream_decode(
        d: *mut OpusMSDecoder,
        data: *const c_uchar,
        len: i32,
        pcm: *mut i16,
        frame_size: c_int,
        decode_fec: c_int,
    ) -> c_int;
    pub fn opus_multistream_decoder_destroy(d: *mut OpusMSDecoder);
}
