//! Stream audio: Opus packets from the host, decoded with libopus and played
//! through ALSA's default device (48 kHz stereo, the stream's native
//! format), which is PipeWire: the speaker, the 3.5 mm jack or a Bluetooth
//! headset, whichever is current.

use std::io;

use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use moonlight_sys as ml;

const DEVICE: &str = "default";

pub struct Audio {
    decoder: *mut ml::OpusMSDecoder,
    pcm: PCM,
    channels: usize,
    frame: usize,
    buf: Vec<i16>,
}

// The decoder is only touched under the stream's audio lock.
unsafe impl Send for Audio {}

impl Audio {
    pub fn open(cfg: &ml::OPUS_MULTISTREAM_CONFIGURATION) -> io::Result<Audio> {
        let mut error = 0;
        let decoder = unsafe {
            ml::opus_multistream_decoder_create(
                cfg.sampleRate,
                cfg.channelCount,
                cfg.streams,
                cfg.coupledStreams,
                cfg.mapping.as_ptr(),
                &mut error,
            )
        };
        if decoder.is_null() || error != ml::OPUS_OK {
            return Err(io::Error::other(format!("opus decoder: error {error}")));
        }
        let channels = cfg.channelCount as usize;
        let frame = cfg.samplesPerFrame as usize;
        let pcm = (|| -> alsa::Result<PCM> {
            let pcm = PCM::new(DEVICE, Direction::Playback, false)?;
            {
                let hw = HwParams::any(&pcm)?;
                hw.set_channels(channels as u32)?;
                hw.set_rate(cfg.sampleRate as u32, ValueOr::Nearest)?;
                hw.set_format(Format::s16())?;
                hw.set_access(Access::RWInterleaved)?;
                // ~30 ms of buffer: low latency, but rides out a late packet.
                hw.set_buffer_size_near((cfg.sampleRate as i64 * 30 / 1000).max(frame as i64 * 4))?;
                hw.set_period_size_near(frame as i64, ValueOr::Nearest)?;
                pcm.hw_params(&hw)?;
            }
            pcm.prepare()?;
            Ok(pcm)
        })()
        .map_err(|e| {
            unsafe { ml::opus_multistream_decoder_destroy(decoder) };
            io::Error::other(format!("{DEVICE}: {e}"))
        })?;
        Ok(Audio {
            decoder,
            pcm,
            channels,
            frame,
            buf: vec![0; frame * channels],
        })
    }

    /// Decode and queue one packet; an empty packet conceals a lost one.
    pub fn play(&mut self, packet: &[u8]) {
        let (ptr, len) = if packet.is_empty() {
            (std::ptr::null(), 0)
        } else {
            (packet.as_ptr(), packet.len() as i32)
        };
        let n = unsafe {
            ml::opus_multistream_decode(
                self.decoder,
                ptr,
                len,
                self.buf.as_mut_ptr(),
                self.frame as i32,
                0,
            )
        };
        if n <= 0 {
            return;
        }
        let samples = &self.buf[..n as usize * self.channels];
        let Ok(io) = self.pcm.io_i16() else { return };
        if io.writei(samples).is_err() {
            // Underrun: start again rather than stall the stream.
            let _ = self.pcm.prepare();
            let _ = io.writei(samples);
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.pcm.drop();
        unsafe { ml::opus_multistream_decoder_destroy(self.decoder) };
    }
}
