//! Sound effects for the introduction. They are synthesized, so the program
//! ships no recordings.
use std::{
    f32::consts::TAU,
    sync::mpsc::{Receiver, Sender, TryRecvError, channel},
    time::Duration,
};

const RATE: f32 = 24_000.;
/// 20 ms, the packet size of the audio backends. Their bounded queue paces the
/// mixer.
const BLOCK: usize = 480;
/// How long a cue takes to become audible once it is sent.
pub const LATENCY: f32 = 0.18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    /// Rising wind while the particles gather.
    Gather,
    /// The mark appears.
    Birth,
    /// A change of scene.
    Whoosh,
    Key(u8),
    Click,
    /// One note of a rising scale.
    Pluck(u8),
    Ready,
}

enum Message {
    Play(Cue),
    Mute(bool),
}

/// Dropping it fades the sound out.
pub struct Sound(Sender<Message>);

impl Sound {
    /// Sound is optional. Without a device the introduction plays silently.
    pub fn start(muted: bool) -> Self {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("intro-sound".into())
            .spawn(move || run(&rx, muted));
        Self(tx)
    }

    #[cfg(test)]
    pub fn silent() -> Self {
        Self(channel().0)
    }

    pub fn play(&self, cue: Cue) {
        let _ = self.0.send(Message::Play(cue));
    }

    pub fn mute(&self, muted: bool) {
        let _ = self.0.send(Message::Mute(muted));
    }
}

fn run(messages: &Receiver<Message>, muted: bool) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    runtime.block_on(async {
        let Ok(audio) = rustysky::audio::platform_audio() else {
            return;
        };
        let mut mixer = Mixer::new(muted);
        loop {
            loop {
                match messages.try_recv() {
                    Ok(Message::Play(cue)) => mixer.play(cue),
                    Ok(Message::Mute(muted)) => mixer.muted = muted,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        mixer.closing = true;
                        break;
                    }
                }
            }
            if mixer.silent() || audio.play_24k(mixer.block()).await.is_err() {
                break;
            }
        }
        // Let the device finish what it already accepted.
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
}

struct Mixer {
    voices: Vec<(Vec<f32>, usize)>,
    echo: Vec<f32>,
    clock: usize,
    gain: f32,
    pad: f32,
    muted: bool,
    closing: bool,
}

impl Mixer {
    fn new(muted: bool) -> Self {
        Self {
            voices: Vec::new(),
            echo: vec![0.; (0.27 * RATE) as usize],
            clock: 0,
            gain: if muted { 0. } else { 1. },
            pad: 0.,
            muted,
            closing: false,
        }
    }

    fn play(&mut self, cue: Cue) {
        self.voices.push((render(cue), 0));
    }

    fn silent(&self) -> bool {
        self.closing && self.gain < 0.001
    }

    fn block(&mut self) -> Vec<i16> {
        let target = if self.muted || self.closing { 0. } else { 1. };
        let mut out = Vec::with_capacity(BLOCK);
        for _ in 0..BLOCK {
            // Ramps reach their target in roughly half a second and four seconds.
            self.gain += (target - self.gain) * 0.0004;
            self.pad += (1. - self.pad) * 0.000_03;
            let mut dry = 0.;
            for (samples, at) in &mut self.voices {
                dry += samples.get(*at).copied().unwrap_or(0.);
                *at += 1;
            }
            let slot = self.clock % self.echo.len();
            let wet = self.echo[slot];
            self.echo[slot] = dry * 0.35 + wet * 0.42;
            let pad = self.pad * pad(self.clock as f64 / f64::from(RATE));
            self.clock += 1;
            // The curve keeps loud moments from clipping.
            let mixed = ((dry + wet + pad) * self.gain).tanh();
            out.push((mixed * 0.7 * f32::from(i16::MAX)) as i16);
        }
        self.voices.retain(|(samples, at)| *at < samples.len());
        out
    }
}

/// A quiet A major chord whose notes swell at different speeds.
fn pad(t: f64) -> f32 {
    use std::f64::consts::TAU;
    let sum: f64 = [110., 164.81, 220., 277.18, 329.63, 493.88]
        .iter()
        .enumerate()
        .map(|(i, freq)| {
            let i = i as f64;
            let swell = 0.6 + 0.4 * (TAU * t * (0.05 + 0.017 * i) + i).sin();
            let detuned = (TAU * freq * t).sin() + (TAU * freq * 1.003 * t).sin();
            detuned * swell * 0.016 / (1. + 0.25 * i)
        })
        .sum();
    sum as f32
}

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2. - 1.
    }
}

fn samples(seconds: f32, mut at: impl FnMut(f32) -> f32) -> Vec<f32> {
    let len = (seconds * RATE) as usize;
    (0..len)
        .map(|i| {
            // Short ramps at both ends avoid audible clicks.
            let edge = (i.min(len - 1 - i) as f32 / 48.).min(1.);
            at(i as f32 / RATE) * edge
        })
        .collect()
}

/// Noise through a band-pass filter that follows `cutoff`, in hertz.
fn wind(seconds: f32, cutoff: impl Fn(f32) -> f32, level: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut noise = Noise(0x9e37_79b9);
    let (mut low, mut band) = (0., 0.);
    samples(seconds, |t| {
        let x = t / seconds;
        let f = 2. * (TAU / 2. * cutoff(x) / RATE).sin();
        low += f * band;
        let high = noise.next() - low - 0.5 * band;
        band += f * high;
        band * level(x)
    })
}

fn bell(freq: f32, t: f32, decay: f32) -> f32 {
    if t < 0. {
        return 0.;
    }
    [(1., 1.), (2., 0.35), (2.76, 0.18), (5.4, 0.06)]
        .iter()
        .map(|(ratio, level)| level * (TAU * freq * ratio * t).sin() * (-t * decay * ratio).exp())
        .sum::<f32>()
        * (t * 400.).min(1.)
}

fn render(cue: Cue) -> Vec<f32> {
    match cue {
        Cue::Gather => wind(2.4, |x| 180. + 2600. * x * x * x, |x| 0.34 * x * x),
        Cue::Birth => {
            let chord = [440., 554.37, 659.25, 880., 1318.5];
            samples(3.2, |t| {
                let notes: f32 = chord
                    .iter()
                    .enumerate()
                    .map(|(i, freq)| bell(*freq, t - 0.07 * i as f32, 1.6))
                    .sum();
                // A falling sine gives the shockwave its weight.
                let drop = 42. * t + 9. * (1. - (-t * 9.).exp());
                0.13 * notes + 0.55 * (TAU * drop).sin() * (-t * 3.2).exp()
            })
        }
        Cue::Whoosh => wind(
            0.7,
            |x| 300. + 1500. * (x * TAU / 2.).sin(),
            |x| 0.2 * (x * TAU / 2.).sin().powi(2),
        ),
        Cue::Key(i) => {
            let mut noise = Noise(0x1234_5678 ^ (u32::from(i) << 8));
            let pitch = 1500. + 130. * f32::from(i * 7 % 5);
            samples(0.05, |t| {
                0.10 * noise.next() * (-t * 420.).exp()
                    + 0.05 * (TAU * pitch * t).sin() * (-t * 160.).exp()
            })
        }
        Cue::Click => samples(0.16, |t| {
            let tick = |t: f32, freq: f32| {
                if t < 0. {
                    0.
                } else {
                    (TAU * freq * t).sin() * (-t * 130.).exp()
                }
            };
            0.32 * tick(t, 1900.) + 0.24 * tick(t - 0.055, 1250.)
        }),
        Cue::Pluck(i) => {
            const SCALE: [f32; 5] = [440., 493.88, 554.37, 659.25, 739.99];
            let i = usize::from(i);
            let freq = SCALE[i % 5] * (1 << (i / 5).min(2)) as f32;
            samples(0.9, |t| 0.13 * bell(freq, t, 5.))
        }
        Cue::Ready => {
            let notes = [220., 329.63, 440., 554.37, 659.25, 880.];
            samples(3., |t| {
                notes
                    .iter()
                    .enumerate()
                    .map(|(i, freq)| 0.10 * bell(*freq, t - 0.09 * i as f32, 1.5))
                    .sum()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUES: [Cue; 9] = [
        Cue::Gather,
        Cue::Birth,
        Cue::Whoosh,
        Cue::Key(0),
        Cue::Key(u8::MAX / 7),
        Cue::Click,
        Cue::Pluck(0),
        Cue::Pluck(9),
        Cue::Ready,
    ];

    #[test]
    fn every_cue_is_audible_bounded_and_starts_and_ends_in_silence() {
        for cue in CUES {
            let sound = render(cue);
            let peak = sound.iter().fold(0f32, |a, b| a.max(b.abs()));
            assert!((0.02..1.2).contains(&peak), "{cue:?} peaks at {peak}");
            assert!(sound[0].abs() < 0.001 && sound[sound.len() - 1].abs() < 0.001);
        }
    }

    #[test]
    fn mixer_mutes_without_a_jump_and_stops_after_closing() {
        let level = |block: &[i16]| block.iter().map(|s| s.unsigned_abs()).max().unwrap();
        let mut mixer = Mixer::new(false);
        for cue in CUES {
            mixer.play(cue);
        }
        let mut previous = 0i32;
        for i in 0..200 {
            if i == 100 {
                mixer.muted = true;
            }
            for sample in mixer.block() {
                assert!((i32::from(sample) - previous).abs() < 16_000);
                previous = i32::from(sample);
            }
        }
        assert_eq!(level(&mixer.block()), 0);
        assert!(!mixer.silent());
        mixer.muted = false;
        for _ in 0..50 {
            mixer.block();
        }
        assert!(level(&mixer.block()) > 0);
        mixer.closing = true;
        let blocks = (0..200).take_while(|_| {
            mixer.block();
            !mixer.silent()
        });
        assert!(blocks.count() < 100);
    }
}
