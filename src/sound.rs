//! The end-of-session chime: three soft sine tones (880, 660, 880 Hz), like
//! the design's Web Audio version, synthesized into a WAV and played async.

use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

const RATE: u32 = 44_100;

/// Soft sine notes, each a start time (s) and a pitch (Hz), as a WAV.
fn wav(notes: &[(f32, f32)]) -> Vec<u8> {
        let len = (RATE as f32 * 1.0) as usize;
        let mut samples = vec![0f32; len];
        for &(delay, freq) in notes {
            let start = (delay * RATE as f32) as usize;
            for n in 0..(0.55 * RATE as f32) as usize {
                let t = n as f32 / RATE as f32;
                // 20 ms linear attack to 0.18, then exponential decay to 0.001 at 0.5 s.
                let gain = if t < 0.02 { 0.18 * t / 0.02 } else { 0.18 * (0.001f32 / 0.18).powf(((t - 0.02) / 0.48).min(1.2)) };
                if let Some(s) = samples.get_mut(start + n) {
                    *s += gain * (std::f32::consts::TAU * freq * t).sin();
                }
            }
        }
        let data: Vec<u8> = samples
            .iter()
            .flat_map(|s| ((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes())
            .collect();
        let mut out = Vec::with_capacity(44 + data.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&RATE.to_le_bytes());
        out.extend_from_slice(&(RATE * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out
}

/// The end of a session.
pub fn chime() {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    play(WAV.get_or_init(|| wav(&[(0.0, 880.0), (0.22, 660.0), (0.44, 880.0)])));
}

/// The nudge: one bell-like ding, an octave and a twelfth over its base.
pub fn ding() {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    play(WAV.get_or_init(|| wav(&[(0.0, 587.0), (0.0, 1174.0), (0.0, 1761.0)])));
}

fn play(wav: &'static [u8]) {
    // SND_MEMORY treats the "name" pointer as the WAV bytes; the buffer is
    // static, so it outlives the async playback.
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr() as *const u16), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}
