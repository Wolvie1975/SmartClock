//! Wake word: the user's own phrase, recorded a few times in Settings.
//!
//! Matching is by example: [`build_reference`] keeps the MFCC features of each
//! recording (not the audio), and the listener compares the last moment of microphone
//! audio with each of them by dynamic time warping, which allows for the phrase being
//! said faster or slower. How closely the recordings match *each other* sets the bar,
//! so the detector calibrates itself to the voice and the room.
//!
//! [`Listener`] keeps the microphone open on its own thread. After a detection it
//! records the request that follows until the speaker goes quiet, and sends it back as
//! [`WakeEvent::Request`] for Whisper. Nothing is sent anywhere, and no audio is saved.

use crate::capture::{open_mono, Audio};
use crate::mfcc::{Feature, Frame, Mfcc, COEFFS};
use crate::models::models_dir;
use crate::resample::{resample, rms};
use crate::WHISPER_RATE;
use anyhow::{bail, Context};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Recordings of the phrase needed to build the reference.
pub const SAMPLES_NEEDED: usize = 3;
/// How long Settings records each sample.
pub const SAMPLE_SECONDS: f32 = 2.5;
const MAGIC: &[u8; 8] = b"SCWAKE01";
/// The chime plays as recording starts; skip it.
const SKIP_CHIME: Duration = Duration::from_millis(400);
/// The request ends after this much quiet…
const END_SILENCE: Duration = Duration::from_millis(900);
/// …or gives up if nothing is said within this time…
const START_WITHIN: Duration = Duration::from_secs(4);
/// …and never runs longer than this.
const MAX_REQUEST: Duration = Duration::from_secs(10);
/// Score the window every this many frames (30 ms).
const EVERY: usize = 3;
/// A match fires once it stops improving for this many frames.
const SETTLE: usize = 15;

/// Where the reference is kept.
pub fn reference_path() -> PathBuf {
    models_dir().join("wake-word.bin")
}

pub fn is_trained() -> bool {
    reference_path().is_file()
}

/// Delete the reference (RECORD AGAIN in Settings).
pub fn forget() -> std::io::Result<()> {
    match std::fs::remove_file(reference_path()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// How readily the phrase is accepted. Higher hears it more often, but is fooled more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitivity {
    Low,
    Normal,
    High,
}

impl Sensitivity {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "low" => Self::Low,
            "high" => Self::High,
            _ => Self::Normal,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }

    /// The lowest score that counts. A score of 1.0 means "as close as the recordings
    /// are to each other".
    pub fn min_score(self) -> f32 {
        match self {
            Self::Low => 0.8,
            Self::Normal => 0.68,
            Self::High => 0.58,
        }
    }
}

// ---------------------------------------------------------------------------
// Recording the phrase

/// Cut the quiet before and after the phrase (16 kHz audio).
pub fn trim_silence(samples: &[f32]) -> Vec<f32> {
    const FRAME: usize = 320; // 20 ms
    const PAD: usize = 4; // frames kept either side
    let levels: Vec<f32> = samples.chunks(FRAME).map(rms).collect();
    let peak = levels.iter().copied().fold(0.0, f32::max);
    let floor = (peak * 0.15).max(0.004);
    match (
        levels.iter().position(|&l| l >= floor),
        levels.iter().rposition(|&l| l >= floor),
    ) {
        (Some(first), Some(last)) => {
            let start = first.saturating_sub(PAD) * FRAME;
            let end = ((last + 1 + PAD) * FRAME).min(samples.len());
            samples[start..end].to_vec()
        }
        _ => Vec::new(),
    }
}

/// Check one recording of the phrase and return it trimmed, or say what was wrong.
pub fn check_sample(audio: &Audio) -> Result<Vec<f32>, String> {
    if audio.peak_level < 0.01 {
        return Err("didn't hear the phrase: speak up, or check the microphone".into());
    }
    let trimmed = trim_silence(&audio.samples);
    let secs = trimmed.len() as f32 / WHISPER_RATE as f32;
    if secs < 0.35 {
        return Err("too short: use two or three words, like \"hey clock\"".into());
    }
    if secs > 2.2 {
        return Err("too long: keep the phrase under two seconds".into());
    }
    Ok(trimmed)
}

/// The recordings' features, and how far apart they typically are.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    templates: Vec<Vec<Feature>>,
    /// Typical DTW distance between two recordings of the phrase.
    typical: f32,
}

impl Reference {
    /// Build from checked (trimmed) recordings. Fails if one doesn't sound like the others.
    pub fn from_samples(samples: &[Vec<f32>]) -> anyhow::Result<Self> {
        if samples.len() < 2 {
            bail!("record the phrase at least twice");
        }
        let templates: Vec<Vec<Feature>> = samples
            .iter()
            .map(|s| normalize(&features(&Mfcc::of(s))))
            .collect();
        let mut pairs = Vec::new();
        for i in 0..templates.len() {
            for j in i + 1..templates.len() {
                pairs.push(dtw(&templates[i], &templates[j]));
            }
        }
        pairs.sort_by(f32::total_cmp);
        let typical = pairs[pairs.len() / 2].max(0.02);
        // A recording far from the others (a cough, a different phrase) spoils matching.
        // Compared with the two that agree best.
        if *pairs.last().expect("pairs") > pairs[0].max(0.02) * 3.0 {
            bail!("the recordings didn't sound alike: say the same phrase the same way each time");
        }
        Ok(Self { templates, typical })
    }

    /// How well a stretch of audio features matches: 1.0 is as close as the recordings
    /// are to each other, lower is further. Uses the best two recordings.
    fn score(&self, window: &[Feature]) -> f32 {
        let mut d: Vec<f32> = self
            .templates
            .iter()
            .map(|t| {
                let n = t.len().min(window.len());
                dtw(t, &normalize(&window[window.len() - n..]))
            })
            .collect();
        d.sort_by(f32::total_cmp);
        let best = if d.len() >= 2 {
            (d[0] + d[1]) / 2.0
        } else {
            d[0]
        };
        self.typical / best.max(1e-6)
    }

    fn longest(&self) -> usize {
        self.templates.iter().map(Vec::len).max().unwrap_or(0)
    }

    fn shortest(&self) -> usize {
        self.templates.iter().map(Vec::len).min().unwrap_or(0)
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut b = MAGIC.to_vec();
        b.extend(self.typical.to_le_bytes());
        b.extend((self.templates.len() as u32).to_le_bytes());
        for t in &self.templates {
            b.extend((t.len() as u32).to_le_bytes());
            for f in t {
                for x in f {
                    b.extend(x.to_le_bytes());
                }
            }
        }
        b
    }

    fn from_bytes(b: &[u8]) -> anyhow::Result<Self> {
        let mut r = Reader { b, at: 0 };
        if r.take(MAGIC.len())? != MAGIC {
            bail!("not a wake-word file");
        }
        let typical = r.f32()?;
        let count = r.u32()? as usize;
        let mut templates = Vec::with_capacity(count.min(16));
        for _ in 0..count {
            let len = r.u32()? as usize;
            let mut t = Vec::with_capacity(len.min(1_000));
            for _ in 0..len {
                let mut f = [0.0; COEFFS];
                for x in &mut f {
                    *x = r.f32()?;
                }
                t.push(f);
            }
            templates.push(t);
        }
        if templates.is_empty() || templates.iter().any(Vec::is_empty) {
            bail!("the wake-word file is empty");
        }
        Ok(Self { templates, typical })
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> anyhow::Result<&[u8]> {
        let s = self
            .b
            .get(self.at..self.at + n)
            .context("the wake-word file is cut short")?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> anyhow::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn f32(&mut self) -> anyhow::Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into()?))
    }
}

/// Build the reference from checked recordings and save it, replacing any earlier one.
pub fn build_reference(samples: &[Vec<f32>]) -> anyhow::Result<()> {
    let reference = Reference::from_samples(samples)?;
    std::fs::create_dir_all(models_dir()).context("creating the models folder")?;
    let path = reference_path();
    std::fs::write(&path, reference.to_bytes())
        .with_context(|| format!("saving {}", path.display()))?;
    tracing::info!(path = %path.display(), typical = reference.typical, "wake word saved");
    Ok(())
}

fn load_reference() -> anyhow::Result<Reference> {
    let path = reference_path();
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    Reference::from_bytes(&bytes)
}

fn features(frames: &[Frame]) -> Vec<Feature> {
    frames.iter().map(|f| f.feature).collect()
}

/// Subtract each coefficient's mean, so the microphone's own colouring cancels out.
fn normalize(seq: &[Feature]) -> Vec<Feature> {
    let mut mean = [0.0; COEFFS];
    for f in seq {
        for (m, x) in mean.iter_mut().zip(f) {
            *m += x;
        }
    }
    let n = seq.len().max(1) as f32;
    mean.iter_mut().for_each(|m| *m /= n);
    seq.iter()
        .map(|f| {
            let mut out = *f;
            out.iter_mut().zip(&mean).for_each(|(x, m)| *x -= m);
            out
        })
        .collect()
}

/// Cosine distance between two frames: 0 is the same shape, 2 the opposite.
fn distance(a: &Feature, b: &Feature) -> f32 {
    let (mut dot, mut na, mut nb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    1.0 - dot / (na.sqrt() * nb.sqrt()).max(1e-9)
}

/// Dynamic time warping: the cheapest alignment of two sequences, as the average
/// frame distance along it.
fn dtw(a: &[Feature], b: &[Feature]) -> f32 {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return f32::INFINITY;
    }
    let mut prev = vec![f32::INFINITY; m + 1];
    let mut cur = vec![f32::INFINITY; m + 1];
    prev[0] = 0.0;
    for ai in a {
        cur[0] = f32::INFINITY;
        for j in 1..=m {
            let best = prev[j - 1].min(prev[j]).min(cur[j - 1]);
            cur[j] = distance(ai, &b[j - 1]) + best;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[m] / (n + m) as f32
}

// ---------------------------------------------------------------------------
// Listening

/// What the listener reports.
#[derive(Debug)]
pub enum WakeEvent {
    /// The phrase was heard (score ≥ the sensitivity's minimum); recording the request.
    Heard { score: f32 },
    /// The request, 16 kHz mono, for Whisper.
    Request(Audio),
    /// The phrase was heard but nothing followed it.
    NothingSaid,
    /// The microphone stopped working; the listener has stopped.
    Failed(String),
}

/// Listens for the wake word until dropped.
pub struct Listener {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Microphone name.
    pub device: String,
}

impl Listener {
    /// Start listening on `device` (`None` = system default). Fails if the wake word
    /// isn't recorded yet or the microphone can't be opened.
    pub fn start(
        device: Option<String>,
        sensitivity: Sensitivity,
        events: mpsc::Sender<WakeEvent>,
    ) -> anyhow::Result<Self> {
        let reference = load_reference()?;
        let paused = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (p, s) = (paused.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("wake-word".into())
            .spawn(move || listen(device, reference, sensitivity, p, s, events, ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(device)) => Ok(Self {
                paused,
                stop,
                thread: Some(thread),
                device,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(e))
            }
            Err(_) => Err(anyhow::anyhow!("the wake-word listener stopped")),
        }
    }

    /// While paused, audio is ignored (push-to-talk, a request in progress, Settings).
    pub fn pause(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Finds the phrase in a stream of frames.
struct Spotter {
    reference: Reference,
    min_score: f32,
    frames: VecDeque<Frame>,
    since_scored: usize,
    /// Best score of a match in progress, and frames since it last improved.
    candidate: Option<(f32, usize)>,
    /// Background level.
    noise: f32,
}

impl Spotter {
    fn new(reference: Reference, sensitivity: Sensitivity) -> Self {
        Self {
            reference,
            min_score: sensitivity.min_score(),
            frames: VecDeque::new(),
            since_scored: 0,
            candidate: None,
            noise: 0.003,
        }
    }

    fn reset(&mut self) {
        self.frames.clear();
        self.candidate = None;
        self.since_scored = 0;
    }

    /// Add a frame; returns the score when the phrase has just been said.
    fn push(&mut self, frame: Frame) -> Option<f32> {
        self.noise = self.noise * 0.995 + frame.level.min(self.noise * 3.0) * 0.005;
        self.frames.push_back(frame);
        let keep = self.reference.longest();
        while self.frames.len() > keep {
            self.frames.pop_front();
        }
        self.since_scored += 1;
        if self.since_scored < EVERY || self.frames.len() < self.reference.shortest() {
            return None;
        }
        self.since_scored = 0;

        let score = if self.speech_in_window() {
            let window: Vec<Feature> = self.frames.iter().map(|f| f.feature).collect();
            self.reference.score(&window)
        } else {
            0.0
        };
        match self.candidate {
            Some((best, _)) if score > best => self.candidate = Some((score, 0)),
            Some((best, age)) => {
                let age = age + EVERY;
                if age >= SETTLE {
                    self.reset();
                    return Some(best);
                }
                self.candidate = Some((best, age));
            }
            None if score >= self.min_score => self.candidate = Some((score, 0)),
            None => {}
        }
        None
    }

    /// Someone is talking in the window (not just the room).
    fn speech_in_window(&self) -> bool {
        let loud = (self.noise * 4.0).max(0.008);
        let voiced = self.frames.iter().filter(|f| f.level > loud).count();
        voiced * 4 >= self.frames.len()
    }
}

enum State {
    Listening,
    Capturing {
        started: Instant,
        samples: Vec<f32>,
        peak: f32,
        spoke: bool,
        quiet: Duration,
    },
}

fn listen(
    device: Option<String>,
    reference: Reference,
    sensitivity: Sensitivity,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    events: mpsc::Sender<WakeEvent>,
    ready: mpsc::Sender<Result<String, String>>,
) {
    let (block_tx, block_rx) = mpsc::channel::<Vec<f32>>();
    let stream = match open_mono(device.as_deref(), move |mono, _| {
        let _ = block_tx.send(mono.to_vec());
    }) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(format!("{e:#}")));
            return;
        }
    };
    let rate = stream.rate;
    tracing::info!(device = %stream.name, rate, ?sensitivity, "listening for the wake word");
    let _ = ready.send(Ok(stream.name.clone()));

    let mut mfcc = Mfcc::new();
    let mut spotter = Spotter::new(reference, sensitivity);
    let mut frames = Vec::new();
    let mut state = State::Listening;
    let mut was_paused = false;
    while !stop.load(Ordering::Relaxed) {
        let block = match block_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(b) => b,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = events.send(WakeEvent::Failed("the microphone stopped".into()));
                return;
            }
        };
        if paused.load(Ordering::Relaxed) {
            was_paused = true;
            continue;
        }
        if was_paused {
            was_paused = false;
            spotter.reset();
            mfcc = Mfcc::new();
            state = State::Listening;
        }
        match &mut state {
            State::Listening => {
                frames.clear();
                mfcc.push(&resample(&block, rate, WHISPER_RATE), &mut frames);
                for f in frames.drain(..) {
                    if let Some(score) = spotter.push(f) {
                        tracing::info!(score, "wake word heard");
                        let _ = events.send(WakeEvent::Heard { score });
                        state = State::Capturing {
                            started: Instant::now(),
                            samples: Vec::with_capacity(rate as usize * 5),
                            peak: 0.0,
                            spoke: false,
                            quiet: Duration::ZERO,
                        };
                        break;
                    }
                }
            }
            State::Capturing {
                started,
                samples,
                peak,
                spoke,
                quiet,
            } => {
                let elapsed = started.elapsed();
                if elapsed < SKIP_CHIME {
                    continue;
                }
                let level = rms(&block);
                samples.extend_from_slice(&block);
                *peak = peak.max(level);
                if level > (spotter.noise * 3.0).max(0.006) {
                    *spoke = true;
                    *quiet = Duration::ZERO;
                } else {
                    *quiet += Duration::from_secs_f32(block.len() as f32 / rate as f32);
                }
                if !*spoke && elapsed >= START_WITHIN {
                    let _ = events.send(WakeEvent::NothingSaid);
                } else if (*spoke && *quiet >= END_SILENCE) || elapsed >= MAX_REQUEST {
                    let audio = Audio {
                        samples: resample(samples, rate, WHISPER_RATE),
                        duration: elapsed,
                        peak_level: *peak,
                    };
                    let _ = events.send(WakeEvent::Request(audio));
                } else {
                    continue;
                }
                spotter.reset();
                mfcc = Mfcc::new();
                state = State::Listening;
            }
        }
    }
    drop(stream);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    /// A made-up "phrase": a few tones in a row, sped up or slowed down by `speed`.
    fn phrase(speed: f32, amp: f32) -> Vec<f32> {
        let mut out = Vec::new();
        for (f, secs) in [(300.0, 0.15), (900.0, 0.2), (500.0, 0.15), (1500.0, 0.2)] {
            let n = (secs * speed * 16_000.0) as usize;
            out.extend((0..n).map(|i| amp * (2.0 * PI * f * i as f32 / 16_000.0).sin()));
        }
        out
    }

    fn other() -> Vec<f32> {
        (0..11_000)
            .map(|i| 0.3 * (2.0 * PI * 2_400.0 * i as f32 / 16_000.0).sin())
            .collect()
    }

    #[test]
    fn trims_quiet_around_the_phrase() {
        let mut s = vec![0.0; 16_000];
        s.extend(phrase(1.0, 0.3));
        s.extend(vec![0.0; 16_000]);
        let t = trim_silence(&s);
        let n = phrase(1.0, 0.3).len();
        assert!(
            t.len() >= n && t.len() <= n + 2 * 4 * 320 + 320,
            "{}",
            t.len()
        );
        assert!(trim_silence(&[0.0; 8_000]).is_empty());
    }

    #[test]
    fn checks_samples() {
        let audio = |s: Vec<f32>| Audio {
            peak_level: 0.2,
            duration: Duration::from_secs(2),
            samples: s,
        };
        assert!(check_sample(&audio(phrase(1.0, 0.3))).is_ok());
        assert!(check_sample(&audio(phrase(0.3, 0.3)))
            .unwrap_err()
            .starts_with("too short"));
        assert!(check_sample(&audio(phrase(3.5, 0.3)))
            .unwrap_err()
            .starts_with("too long"));
        let quiet = Audio {
            peak_level: 0.001,
            ..audio(phrase(1.0, 0.001))
        };
        assert!(check_sample(&quiet).is_err());
    }

    #[test]
    fn reference_round_trips_and_rejects_odd_recordings() {
        let r = Reference::from_samples(&[phrase(1.0, 0.3), phrase(0.9, 0.25), phrase(1.1, 0.3)])
            .unwrap();
        assert_eq!(Reference::from_bytes(&r.to_bytes()).unwrap(), r);
        assert!(Reference::from_bytes(b"SCWAKE01\0").is_err());
        assert!(Reference::from_samples(&[phrase(1.0, 0.3), phrase(1.0, 0.3), other()]).is_err());
    }

    #[test]
    fn spots_the_phrase_in_a_stream_but_not_other_sounds() {
        let r = Reference::from_samples(&[phrase(1.0, 0.3), phrase(0.9, 0.25), phrase(1.1, 0.3)])
            .unwrap();
        let run = |audio: &[f32]| -> Option<f32> {
            let mut s = Spotter::new(r.clone(), Sensitivity::Normal);
            let mut frames = Vec::new();
            Mfcc::new().push(audio, &mut frames);
            frames.into_iter().find_map(|f| s.push(f))
        };
        let mut stream = vec![0.001; 16_000];
        stream.extend(phrase(1.05, 0.2)); // a little faster and quieter than recorded
        stream.extend(vec![0.001; 16_000]);
        let score = run(&stream).expect("heard");
        assert!(score >= Sensitivity::Normal.min_score(), "{score}");

        let mut noise = vec![0.001; 16_000];
        noise.extend(other());
        noise.extend(vec![0.001; 16_000]);
        assert_eq!(run(&noise), None);
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use std::f32::consts::PI;

    /// Time the listener's work on 10 s of speech-like audio:
    /// `cargo test --release -p voice wake_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wake_cost() {
        let phrase = |speed: f32| -> Vec<f32> {
            let mut out = Vec::new();
            for (f, secs) in [(300.0, 0.3), (900.0, 0.4), (500.0, 0.3), (1500.0, 0.4)] {
                let n = (secs * speed * 16_000.0) as usize;
                out.extend((0..n).map(|i| 0.3 * (2.0 * PI * f * i as f32 / 16_000.0).sin()));
            }
            out
        };
        let r = Reference::from_samples(&[phrase(1.0), phrase(0.95), phrase(1.05)]).unwrap();
        println!("template frames: {}..{}", r.shortest(), r.longest());
        let audio: Vec<f32> = (0..7).flat_map(|_| phrase(1.1)).collect();
        let secs = audio.len() as f32 / 16_000.0;
        let t = Instant::now();
        let mut frames = Vec::new();
        Mfcc::new().push(&audio, &mut frames);
        let mfcc = t.elapsed();
        let mut s = Spotter::new(r, Sensitivity::Normal);
        let t = Instant::now();
        let hits = frames.into_iter().filter_map(|f| s.push(f)).count();
        let spot = t.elapsed();
        println!(
            "{secs:.1} s of audio: mfcc {mfcc:?}, spotting {spot:?} ({hits} hits) = {:.0}% of a core",
            (mfcc + spot).as_secs_f32() / secs * 100.0
        );
    }
}
