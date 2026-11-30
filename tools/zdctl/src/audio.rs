//! Speaker-to-microphone loopback: play a tone on the device's speaker,
//! record it with the built-in microphone, and look for it in the recording.

pub const RATE: u32 = 48_000;
const AMPLITUDE: f64 = 8000.0;

/// A 16-bit stereo WAV of `secs` of a sine at `freq` Hz.
pub fn tone_wav(freq: f64, secs: f64) -> Vec<u8> {
    let frames = (RATE as f64 * secs) as u32;
    let data_len = frames * 4;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&2u16.to_le_bytes()); // channels
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 4).to_le_bytes());
    w.extend_from_slice(&4u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let v =
            (AMPLITUDE * (2.0 * std::f64::consts::PI * freq * i as f64 / RATE as f64).sin()) as i16;
        w.extend_from_slice(&v.to_le_bytes());
        w.extend_from_slice(&v.to_le_bytes());
    }
    w
}

/// The samples of one channel of a 16-bit PCM WAV.
pub fn wav_channel(wav: &[u8], channel: usize) -> Result<Vec<i16>, String> {
    if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err("recording is not a WAV file".into());
    }
    let mut pos = 12;
    let mut channels = 0usize;
    while pos + 8 <= wav.len() {
        let id = &wav[pos..pos + 4];
        let len = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &wav[pos + 8..(pos + 8 + len).min(wav.len())];
        match id {
            b"fmt " if body.len() >= 16 => {
                channels = u16::from_le_bytes([body[2], body[3]]) as usize;
                let bits = u16::from_le_bytes([body[14], body[15]]);
                if bits != 16 {
                    return Err(format!("recording is {bits}-bit, expected 16"));
                }
            }
            b"data" => {
                if channel >= channels {
                    return Err(format!("recording has {channels} channels"));
                }
                return Ok(body
                    .chunks_exact(2 * channels)
                    .map(|f| i16::from_le_bytes([f[2 * channel], f[2 * channel + 1]]))
                    .collect());
            }
            _ => {}
        }
        pos += 8 + len + (len & 1);
    }
    Err("recording has no data".into())
}

/// Magnitude of `freq` in `samples` (Goertzel), normalised by length.
pub fn level(samples: &[i16], freq: f64) -> f64 {
    let k = 2.0 * (2.0 * std::f64::consts::PI * freq / RATE as f64).cos();
    let (mut a, mut b) = (0.0f64, 0.0f64);
    for &v in samples {
        (a, b) = (v as f64 + k * a - b, a);
    }
    (a * a + b * b - k * a * b).max(0.0).sqrt() / samples.len().max(1) as f64
}

/// `len` seconds of `samples` starting at `start` seconds.
pub fn window(samples: &[i16], start: f64, len: f64) -> &[i16] {
    let a = ((start * RATE as f64) as usize).min(samples.len());
    let b = (((start + len) * RATE as f64) as usize).min(samples.len());
    &samples[a..b]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_its_own_tone() {
        let wav = tone_wav(1000.0, 0.5);
        let left = wav_channel(&wav, 0).unwrap();
        assert_eq!(left.len(), 24_000);
        let w = window(&left, 0.1, 0.1);
        assert!(level(w, 1000.0) > 100.0 * level(w, 1500.0));
    }
}
