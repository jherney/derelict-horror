//! Every sound in the game, synthesized at startup and wrapped in a tiny
//! PCM WAV container. No audio assets are shipped.
//!
//! Keeping the generators pure (samples in, samples out) makes them testable
//! without an audio device, which is what the tests at the bottom do.

use bevy::prelude::*;
use std::sync::Arc;

pub const SAMPLE_RATE: u32 = 44_100;

/// Looping ship drone. Constructive interference of the partials is why the
/// buffer is exactly ten seconds: 50/75/25 Hz and the 0.2 Hz LFO all complete
/// whole cycles, so the last sample meets the first without a click.
pub fn drone(vol: f32) -> Vec<i16> {
    let n = (SAMPLE_RATE * 10) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let lfo = 0.75 + 0.25 * (2.0 * std::f32::consts::PI * 0.2 * t).sin();
        let s = 0.55 * (2.0 * std::f32::consts::PI * 50.0 * t).sin()
            + 0.30 * (2.0 * std::f32::consts::PI * 75.0 * t).sin()
            + 0.15 * (2.0 * std::f32::consts::PI * 25.0 * t).sin();
        out.push((s * lfo * vol * 32767.0) as i16);
    }
    out
}

/// lub-DUB over one second; played repeatedly with a gap scaled to distance.
pub fn heartbeat(vol: f32) -> Vec<i16> {
    let n = SAMPLE_RATE as usize;
    let mut out = Vec::with_capacity(n);
    let g = |t: f32, c: f32, w: f32| (-((t - c) / w).powi(2)).exp();
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let thump = (2.0 * std::f32::consts::PI * 55.0 * t).sin() * g(t, 0.12, 0.035)
            + 0.65 * (2.0 * std::f32::consts::PI * 48.0 * t).sin() * g(t, 0.42, 0.045);
        out.push((thump * vol * 32767.0) as i16);
    }
    out
}

/// Cluster of dry high-frequency clicks in dark corners.
pub fn skitter(vol: f32) -> Vec<i16> {
    let n = (SAMPLE_RATE as f32 * 0.45) as usize;
    let mut out = vec![0i16; n];
    let mut rng = noise_state(0xC3A5);
    let mut i = 0;
    while i < n {
        i += (rng() * n as f32 * 0.12) as usize;
        let freq = 900.0 + rng() * 1600.0;
        let len = (SAMPLE_RATE as f32 * 0.012) as usize;
        for k in 0..len.min(n.saturating_sub(i)) {
            let tt = k as f32 / SAMPLE_RATE as f32;
            let env = 1.0 - k as f32 / len as f32;
            out[i + k] =
                ((2.0 * std::f32::consts::PI * freq * tt).sin() * env * vol * 32767.0) as i16;
        }
        i += len;
    }
    out
}

/// Harsh descending shriek on the kill.
pub fn screech(vol: f32) -> Vec<i16> {
    let n = (SAMPLE_RATE as f32 * 1.1) as usize;
    let mut out = Vec::with_capacity(n);
    let mut rng = noise_state(0x5EC1);
    let mut phase = 0.0f32;
    for i in 0..n {
        let frac = i as f32 / n as f32;
        let freq = 820.0 - 620.0 * frac;
        phase += 2.0 * std::f32::consts::PI * freq / SAMPLE_RATE as f32;
        let s = 0.7 * phase.sin() + 0.3 * (rng() * 2.0 - 1.0);
        let env = (1.0 - frac).powi(2);
        out.push((s * env * vol * 32767.0) as i16);
    }
    out
}

/// Two soft rising notes (cell pickup).
pub fn chime(vol: f32) -> Vec<i16> {
    let per = (SAMPLE_RATE as f32 * 0.16) as usize;
    let mut out = Vec::with_capacity(per * 3);
    for (idx, &freq) in [660.0f32, 990.0].iter().enumerate() {
        let len = if idx == 1 { per * 2 } else { per };
        let mut phase = 0.0f32;
        for k in 0..len {
            phase += 2.0 * std::f32::consts::PI * freq / SAMPLE_RATE as f32;
            let env = (1.0 - k as f32 / len as f32).powi(2);
            out.push((phase.sin() * env * vol * 32767.0) as i16);
        }
    }
    out
}

/// Rising arpeggio held at the top (escaped).
pub fn win_jingle(vol: f32) -> Vec<i16> {
    let per = (SAMPLE_RATE as f32 * 0.13) as usize;
    let notes = [329.63f32, 415.30, 554.37, 659.26];
    let mut out = Vec::with_capacity(per * notes.len() + per);
    let last = notes.len() - 1;
    for (idx, &freq) in notes.iter().enumerate() {
        let len = if idx == last { per * 2 } else { per };
        let mut phase = 0.0f32;
        for k in 0..len {
            phase += 2.0 * std::f32::consts::PI * freq / SAMPLE_RATE as f32;
            let env = if idx == last {
                (1.0 - k as f32 / len as f32).powi(2)
            } else {
                0.9
            };
            out.push((phase.sin() * env * vol * 32767.0) as i16);
        }
    }
    out
}

/// Metallic clank of a thrown can: a noise click over three decaying partials.
pub fn clank(vol: f32) -> Vec<i16> {
    let n = (SAMPLE_RATE as f32 * 0.5) as usize;
    let mut out = Vec::with_capacity(n);
    let mut rng = noise_state(0xCA11);
    let tau = 2.0 * std::f32::consts::PI;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let ring = (tau * 520.0 * t).sin() * (-t * 9.0).exp()
            + 0.6 * (tau * 1130.0 * t).sin() * (-t * 14.0).exp()
            + 0.4 * (tau * 1810.0 * t).sin() * (-t * 20.0).exp();
        let click = (rng() * 2.0 - 1.0) * (-t * 90.0).exp();
        out.push(((0.45 * ring + 0.4 * click) * vol * 32767.0) as i16);
    }
    out
}

/// Short dry switch tick (flashlight on/off).
pub fn click(vol: f32) -> Vec<i16> {
    let n = (SAMPLE_RATE as f32 * 0.03) as usize;
    let mut rng = noise_state(0x71C4);
    (0..n)
        .map(|i| {
            let env = 1.0 - i as f32 / n as f32;
            ((rng() * 2.0 - 1.0) * env * env * vol * 32767.0) as i16
        })
        .collect()
}

/// Two quick beeps: the security door unlocking.
pub fn unlock(vol: f32) -> Vec<i16> {
    let beep = (SAMPLE_RATE as f32 * 0.09) as usize;
    let gap = (SAMPLE_RATE as f32 * 0.05) as usize;
    let mut out = Vec::with_capacity(beep * 2 + gap);
    for (idx, &freq) in [880.0f32, 1320.0].iter().enumerate() {
        if idx == 1 {
            out.extend(std::iter::repeat(0i16).take(gap));
        }
        let mut phase = 0.0f32;
        for k in 0..beep {
            phase += 2.0 * std::f32::consts::PI * freq / SAMPLE_RATE as f32;
            let env = (1.0 - k as f32 / beep as f32).sqrt();
            out.push((phase.sin() * env * vol * 32767.0) as i16);
        }
    }
    out
}

/// Deterministic xorshift noise source in 0..1, shared by the synth and the
/// panel textures.
pub fn noise_state(seed: u32) -> impl FnMut() -> f32 {
    let mut s = seed.max(1);
    move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s % 10_000) as f32 / 10_000.0
    }
}

/// Minimal 16-bit mono PCM WAV container around raw samples.
pub fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

pub fn into_source(samples: Vec<i16>) -> AudioSource {
    AudioSource {
        bytes: Arc::from(wav_bytes(&samples).into_boxed_slice()),
    }
}

#[derive(Resource)]
pub struct SoundBank {
    pub drone: Handle<AudioSource>,
    pub heartbeat: Handle<AudioSource>,
    pub skitter: Handle<AudioSource>,
    pub screech: Handle<AudioSource>,
    pub chime: Handle<AudioSource>,
    pub win: Handle<AudioSource>,
    pub clank: Handle<AudioSource>,
    pub click: Handle<AudioSource>,
    pub unlock: Handle<AudioSource>,
}

impl SoundBank {
    pub fn load(audio: &mut Assets<AudioSource>) -> Self {
        Self {
            drone: audio.add(into_source(drone(0.35))),
            heartbeat: audio.add(into_source(heartbeat(0.5))),
            skitter: audio.add(into_source(skitter(0.35))),
            screech: audio.add(into_source(screech(0.7))),
            chime: audio.add(into_source(chime(0.45))),
            win: audio.add(into_source(win_jingle(0.5))),
            clank: audio.add(into_source(clank(0.6))),
            click: audio.add(into_source(click(0.4))),
            unlock: audio.add(into_source(unlock(0.4))),
        }
    }
}

/// One-shot sound effect. DESPAWN removes the entity when playback ends; the
/// default (ONCE) would leave it alive forever.
pub fn play_sfx(commands: &mut Commands, sound: &Handle<AudioSource>) {
    commands.spawn((AudioPlayer::new(sound.clone()), PlaybackSettings::DESPAWN));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_container_is_well_formed() {
        let samples = vec![0i16, 100, -100, i16::MAX];
        let wav = wav_bytes(&samples);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        let riff_len = u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize;
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(riff_len, wav.len() - 8);
        assert_eq!(data_len, samples.len() * 2);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
    }

    #[test]
    fn drone_loops_without_a_click() {
        let samples = drone(0.5);
        assert_eq!(samples.len(), (SAMPLE_RATE * 10) as usize);
        // Every partial ends a whole number of cycles, so both ends sit near
        // zero rather than at a step discontinuity.
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap() as f32;
        assert!(
            samples[0].unsigned_abs() as f32 <= 1.0,
            "start jumps: {}",
            samples[0]
        );
        assert!(
            (samples[samples.len() - 1].unsigned_abs() as f32) < peak * 0.02,
            "end does not return to zero"
        );
    }

    #[test]
    fn one_shot_sounds_stay_in_range() {
        for (name, samples) in [
            ("heartbeat", heartbeat(0.5)),
            ("skitter", skitter(0.5)),
            ("screech", screech(0.5)),
            ("chime", chime(0.5)),
            ("win", win_jingle(0.5)),
            ("clank", clank(0.5)),
            ("click", click(0.5)),
            ("unlock", unlock(0.5)),
        ] {
            assert!(!samples.is_empty(), "{name} is empty");
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(peak > 0, "{name} is silent");
            assert!(
                (peak as f32) < 32767.0,
                "{name} clips at full scale ({peak}); lower its volume"
            );
        }
    }

    #[test]
    fn noise_is_deterministic_and_bounded() {
        let mut a = noise_state(42);
        let mut b = noise_state(42);
        for _ in 0..100 {
            let v = a();
            assert_eq!(v, b());
            assert!((0.0..=1.0).contains(&v));
        }
    }
}
