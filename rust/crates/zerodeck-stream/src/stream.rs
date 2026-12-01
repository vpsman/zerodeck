//! A running stream: moonlight-common-c's connection, with its C callbacks
//! routed to a [`VideoSink`] (decode and display), Opus audio to ALSA, and
//! status back to the caller. moonlight-common-c allows one connection per
//! process, so the state is global.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, MutexGuard};

use moonlight_sys as ml;

use crate::audio::Audio;

/// Where decoded-to-be video goes. `setup` runs before the first frame;
/// `submit` gets one Annex-B access unit (start codes included, SPS/PPS
/// ahead of IDR frames) and returns false to ask the host for an IDR frame.
pub trait VideoSink: Send {
    fn setup(&mut self, width: i32, height: i32, fps: i32) -> io::Result<()>;
    fn submit(
        &mut self,
        len: usize,
        chunks: &mut dyn Iterator<Item = &[u8]>,
        idr: bool,
        _number: i32,
    ) -> bool;
    fn frame_timing(&mut self, _host: u16, _enqueue_us: u64) {}
    fn stop(&mut self) {}
}

/// Counts frames; for testing the protocol without a display.
#[derive(Default)]
pub struct CountingSink {
    pub frames: u64,
    pub bytes: u64,
}

impl VideoSink for CountingSink {
    fn setup(&mut self, width: i32, height: i32, fps: i32) -> io::Result<()> {
        eprintln!("video: {width}x{height}@{fps}");
        Ok(())
    }
    fn submit(
        &mut self,
        len: usize,
        _chunks: &mut dyn Iterator<Item = &[u8]>,
        _idr: bool,
        _number: i32,
    ) -> bool {
        self.frames += 1;
        self.bytes += len as u64;
        if self.frames % 120 == 0 {
            eprintln!("video: {} frames, {} KiB", self.frames, self.bytes / 1024);
        }
        true
    }
}

#[derive(Debug)]
pub enum Event {
    Stage(String),
    Started,
    /// Connection quality changed (true = poor).
    Poor(bool),
    /// The stream ended: graceful, or why not.
    Ended(Result<(), String>),
}

// Separate locks: audio must never wait behind a video decode.
static VIDEO: Mutex<Option<Box<dyn VideoSink>>> = Mutex::new(None);
static AUDIO: Mutex<Option<Audio>> = Mutex::new(None);
static EVENTS: Mutex<Option<Sender<Event>>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn send(e: Event) {
    if let Some(tx) = lock(&EVENTS).as_ref() {
        let _ = tx.send(e);
    }
}

pub struct Config {
    /// Host address and the server info moonlight-common-c needs.
    pub address: String,
    pub app_version: String,
    pub gfe_version: String,
    pub codec_support: i32,
    /// RTSP session URL from launch/resume.
    pub rtsp_url: String,
    pub width: i32,
    pub height: i32,
    pub fps: i32,
    /// Kbit/s.
    pub bitrate: i32,
    pub device_audio: bool,
    /// The input key and key id sent with launch.
    pub ri_key: [u8; 16],
    pub ri_key_id: i32,
}

/// Start the stream; returns once connected (or failed). Events (including
/// the end of the stream) arrive on the returned channel. Call [`stop`] to
/// end it.
pub fn start(cfg: &Config, video: Box<dyn VideoSink>) -> Result<Receiver<Event>, String> {
    let (tx, rx) = channel();
    *lock(&VIDEO) = Some(video);
    *lock(&AUDIO) = None;
    *lock(&EVENTS) = Some(tx);
    let address = CString::new(cfg.address.clone()).map_err(|e| e.to_string())?;
    let app_version = CString::new(cfg.app_version.clone()).map_err(|e| e.to_string())?;
    let gfe_version = CString::new(cfg.gfe_version.clone()).map_err(|e| e.to_string())?;
    let rtsp = CString::new(cfg.rtsp_url.clone()).map_err(|e| e.to_string())?;
    unsafe {
        let mut server: ml::SERVER_INFORMATION = std::mem::zeroed();
        ml::LiInitializeServerInformation(&mut server);
        server.address = address.as_ptr();
        server.serverInfoAppVersion = app_version.as_ptr();
        server.serverInfoGfeVersion = gfe_version.as_ptr();
        server.rtspSessionUrl = if cfg.rtsp_url.is_empty() {
            std::ptr::null()
        } else {
            rtsp.as_ptr()
        };
        server.serverCodecModeSupport = cfg.codec_support;

        let mut sc: ml::STREAM_CONFIGURATION = std::mem::zeroed();
        ml::LiInitializeStreamConfiguration(&mut sc);
        sc.width = cfg.width;
        sc.height = cfg.height;
        sc.fps = cfg.fps;
        sc.bitrate = cfg.bitrate;
        sc.packetSize = 1392;
        sc.streamingRemotely = ml::STREAM_CFG_AUTO;
        sc.audioConfiguration = ml::AUDIO_CONFIGURATION_STEREO;
        sc.supportedVideoFormats = ml::VIDEO_FORMAT_H264;
        sc.clientRefreshRateX100 = cfg.fps * 100;
        sc.colorSpace = ml::COLORSPACE_REC_709;
        sc.colorRange = ml::COLOR_RANGE_LIMITED;
        sc.encryptionFlags = ml::ENCFLG_AUDIO;
        for (d, s) in sc.remoteInputAesKey.iter_mut().zip(cfg.ri_key) {
            *d = s as c_char;
        }
        let iv = cfg.ri_key_id.to_be_bytes();
        for (d, s) in sc.remoteInputAesIv.iter_mut().zip(iv) {
            *d = s as c_char;
        }

        let mut cl: ml::CONNECTION_LISTENER_CALLBACKS = std::mem::zeroed();
        ml::LiInitializeConnectionCallbacks(&mut cl);
        cl.stageStarting = Some(stage_starting);
        cl.stageFailed = Some(stage_failed);
        cl.connectionStarted = Some(connection_started);
        cl.connectionTerminated = Some(connection_terminated);
        cl.logMessage = Some(ml::zerodeck_moonlight_log_shim);
        cl.connectionStatusUpdate = Some(status_update);

        let mut dr: ml::DECODER_RENDERER_CALLBACKS = std::mem::zeroed();
        ml::LiInitializeVideoCallbacks(&mut dr);
        dr.setup = Some(video_setup);
        dr.cleanup = Some(video_cleanup);
        dr.submitDecodeUnit = Some(video_submit);
        dr.capabilities = ml::CAPABILITY_DIRECT_SUBMIT;

        let mut ar: ml::AUDIO_RENDERER_CALLBACKS = std::mem::zeroed();
        ml::LiInitializeAudioCallbacks(&mut ar);
        ar.init = if cfg.device_audio {
            Some(audio_init)
        } else {
            Some(silent_init)
        };
        ar.cleanup = Some(audio_cleanup);
        ar.decodeAndPlaySample = Some(audio_play);
        ar.capabilities = ml::CAPABILITY_DIRECT_SUBMIT;

        let r = ml::LiStartConnection(
            &mut server,
            &mut sc,
            &mut cl,
            &mut dr,
            &mut ar,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        );
        if r != 0 {
            return Err(format!("could not start the stream ({r})"));
        }
    }
    Ok(rx)
}

/// End the stream (blocks until moonlight-common-c has shut down).
pub fn stop() {
    unsafe { ml::LiStopConnection() };
    if let Some(mut v) = lock(&VIDEO).take() {
        v.stop();
    }
    *lock(&AUDIO) = None;
    *lock(&EVENTS) = None;
}

#[unsafe(no_mangle)]
extern "C" fn zerodeck_moonlight_log(line: *const c_char) {
    if !line.is_null() {
        let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
        eprint!("moonlight: {line}");
        if !line.ends_with('\n') {
            eprintln!();
        }
    }
}

fn stage_name(stage: c_int) -> String {
    let p = unsafe { ml::LiGetStageName(stage) };
    if p.is_null() {
        stage.to_string()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

extern "C" fn stage_starting(stage: c_int) {
    send(Event::Stage(stage_name(stage)));
}

extern "C" fn stage_failed(stage: c_int, error: c_int) {
    send(Event::Ended(Err(format!(
        "{} failed ({error})",
        stage_name(stage)
    ))));
}

extern "C" fn connection_started() {
    send(Event::Started);
}

extern "C" fn connection_terminated(error: c_int) {
    let why = match error {
        ml::ML_ERROR_GRACEFUL_TERMINATION => Ok(()),
        ml::ML_ERROR_NO_VIDEO_TRAFFIC => Err("no video arrived; check the host's firewall".into()),
        ml::ML_ERROR_NO_VIDEO_FRAME => Err("the network dropped too many frames".into()),
        ml::ML_ERROR_UNEXPECTED_EARLY_TERMINATION => {
            Err("the host ended the stream unexpectedly".into())
        }
        ml::ML_ERROR_PROTECTED_CONTENT => Err("the host is showing protected content".into()),
        e => Err(format!("the connection ended ({e})")),
    };
    send(Event::Ended(why));
}

extern "C" fn status_update(status: c_int) {
    send(Event::Poor(status == ml::CONN_STATUS_POOR));
}

extern "C" fn video_setup(
    format: c_int,
    width: c_int,
    height: c_int,
    fps: c_int,
    _ctx: *mut c_void,
    _flags: c_int,
) -> c_int {
    if format & ml::VIDEO_FORMAT_H264 == 0 {
        return -1;
    }
    match lock(&VIDEO).as_mut().map(|v| v.setup(width, height, fps)) {
        Some(Ok(())) => 0,
        Some(Err(e)) => {
            eprintln!("video setup: {e}");
            -1
        }
        None => -1,
    }
}

extern "C" fn video_cleanup() {
    if let Some(v) = lock(&VIDEO).as_mut() {
        v.stop();
    }
}

extern "C" fn video_submit(du: *mut ml::DECODE_UNIT) -> c_int {
    let mut guard = lock(&VIDEO);
    let Some(video) = guard.as_mut() else {
        return ml::DR_OK;
    };
    unsafe {
        let du = &*du;
        let mut e = du.bufferList;
        let mut chunks = std::iter::from_fn(|| {
            let entry = e.as_ref()?;
            e = entry.next;
            Some(std::slice::from_raw_parts(
                entry.data.cast::<u8>(),
                entry.length as usize,
            ))
        });
        video.frame_timing(du.frameHostProcessingLatency, du.enqueueTimeUs);
        if video.submit(
            du.fullLength as usize,
            &mut chunks,
            du.frameType == ml::FRAME_TYPE_IDR,
            du.frameNumber,
        ) {
            ml::DR_OK
        } else {
            ml::DR_NEED_IDR
        }
    }
}

extern "C" fn silent_init(
    _: c_int,
    _: *const ml::OPUS_MULTISTREAM_CONFIGURATION,
    _: *mut c_void,
    _: c_int,
) -> c_int {
    0
}

extern "C" fn audio_init(
    _config: c_int,
    opus: *const ml::OPUS_MULTISTREAM_CONFIGURATION,
    _ctx: *mut c_void,
    _flags: c_int,
) -> c_int {
    match Audio::open(unsafe { &*opus }) {
        Ok(a) => {
            *lock(&AUDIO) = Some(a);
            0
        }
        Err(e) => {
            // Stream without sound rather than not at all.
            eprintln!("audio: {e}");
            0
        }
    }
}

extern "C" fn audio_cleanup() {
    *lock(&AUDIO) = None;
}

extern "C" fn audio_play(data: *mut c_char, len: c_int) {
    if let Some(a) = lock(&AUDIO).as_mut() {
        let packet = if data.is_null() {
            &[][..]
        } else {
            unsafe { std::slice::from_raw_parts(data as *const u8, len as usize) }
        };
        a.play(packet);
    }
}

pub(crate) fn video_failed(error: io::Error) {
    send(Event::Ended(Err(format!("video: {error}"))));
}
