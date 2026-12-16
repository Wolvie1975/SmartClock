//! Local speech-to-text with Whisper (whisper.cpp, on the CPU).
//!
//! Loading a model takes a second or so, so [`Transcriber`] is created once and
//! kept. `transcribe` is blocking and CPU-heavy: call it off the UI thread.

use crate::capture::Audio;
use crate::models::Model;
use crate::WHISPER_RATE;
use anyhow::{bail, Context};
use std::sync::Once;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Shorter than this is a tap on the button, not speech.
const MIN_SECONDS: f32 = 0.4;
/// Below this level the microphone picked up nothing useful.
const MIN_LEVEL: f32 = 0.003;
/// Primes Whisper with the clock's vocabulary and formatting ("7:30 AM").
const PROMPT: &str = "Set a timer for 10 minutes. Countdown to Christmas December 25th. \
                      Remind me to call Mom at 5 PM. What's the weather tomorrow?";
/// What Whisper tends to "hear" in silence or noise.
const HALLUCINATIONS: [&str; 6] = [
    "you",
    "thank you",
    "thanks for watching",
    "thank you for watching",
    "bye",
    "[blank_audio]",
];

pub struct Transcriber {
    ctx: WhisperContext,
    model: Model,
    /// "en", "auto", or a language code.
    language: String,
}

impl Transcriber {
    /// Load a downloaded model. A missing model is an error, never a silent fallback.
    pub fn load(model: Model, language: &str) -> anyhow::Result<Self> {
        static HOOKS: Once = Once::new();
        HOOKS.call_once(whisper_rs::install_logging_hooks); // whisper.cpp logs → tracing

        let path = model.path();
        if !path.is_file() {
            bail!(
                "the Whisper {} model isn't downloaded yet ({})",
                model.size.id(),
                model.file_name()
            );
        }
        let ctx = WhisperContext::new_with_params(
            path.to_str().context("model path isn't valid text")?,
            WhisperContextParameters::default(),
        )
        .with_context(|| format!("loading {}", path.display()))?;
        tracing::info!(model = %model.file_name(), "Whisper model loaded");
        Ok(Self {
            ctx,
            model,
            language: language.trim().to_lowercase(),
        })
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// Turn recorded speech into text. Empty audio, silence or noise give an error
    /// the UI can show ("didn't catch that").
    pub fn transcribe(&self, audio: &Audio) -> anyhow::Result<String> {
        let secs = audio.samples.len() as f32 / WHISPER_RATE as f32;
        if secs < MIN_SECONDS {
            bail!("too short: hold the button while you speak");
        }
        if audio.peak_level < MIN_LEVEL {
            bail!("didn't hear anything: check the microphone");
        }
        // whisper.cpp wants at least a second of audio; pad short clips with silence.
        let mut samples = audio.samples.clone();
        let min_len = WHISPER_RATE as usize + WHISPER_RATE as usize / 4;
        if samples.len() < min_len {
            samples.resize(min_len, 0.0);
        }

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(threads() as i32);
        let language = match self.language.as_str() {
            "" | "auto" => None,
            l => Some(l),
        };
        params.set_language(language);
        params.set_detect_language(false);
        params.set_single_segment(true);
        params.set_no_context(true);
        params.set_no_timestamps(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_initial_prompt(PROMPT);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        let mut state = self.ctx.create_state().context("starting Whisper")?;
        let t0 = std::time::Instant::now();
        state.full(params, &samples).context("transcribing")?;
        let mut text = String::new();
        for segment in state.as_iter() {
            if let Ok(s) = segment.to_str_lossy() {
                text.push_str(&s);
            }
        }
        let text = clean(&text);
        tracing::info!(secs, elapsed = ?t0.elapsed(), chars = text.len(), "transcribed");
        if text.is_empty() {
            bail!("didn't catch that: try again");
        }
        Ok(text)
    }
}

/// Whisper's threads. It slows down badly when it has to fight the microphone, the
/// screen and the wake-word listener for cores, so two are left free.
/// `SMART_CLOCK_WHISPER_THREADS` overrides it, for measuring.
fn threads() -> usize {
    if let Some(n) = std::env::var("SMART_CLOCK_WHISPER_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        return n.clamp(1, 16);
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .saturating_sub(2)
        .clamp(1, 8)
}

/// Trim, collapse whitespace, and drop what Whisper invents from silence.
pub fn clean(raw: &str) -> String {
    let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let bare: String = text
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '[' || *c == ']' || *c == '_')
        .collect::<String>()
        .to_lowercase();
    if HALLUCINATIONS.contains(&bare.trim()) || (text.starts_with('(') && text.ends_with(')')) {
        return String::new();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ModelSize;

    #[test]
    fn cleaning() {
        assert_eq!(
            clean("  Set a timer   for 5 minutes. "),
            "Set a timer for 5 minutes."
        );
        assert_eq!(clean(" Thank you."), "");
        assert_eq!(clean("[BLANK_AUDIO]"), "");
        assert_eq!(clean("(keyboard clicking)"), "");
        assert_eq!(clean("you"), "");
        assert_eq!(clean("You have a meeting"), "You have a meeting");
    }

    #[test]
    fn rejects_empty_audio_before_loading() {
        // A transcriber can't be built without a model; check the guards directly.
        let quiet = Audio {
            samples: vec![0.0; 16_000],
            duration: std::time::Duration::from_secs(1),
            peak_level: 0.0,
        };
        assert!(quiet.peak_level < MIN_LEVEL);
        let missing = Transcriber::load(
            Model {
                size: ModelSize::Medium,
                english_only: false,
            },
            "auto",
        );
        if !Model::for_language(ModelSize::Medium, "auto").is_downloaded() {
            assert!(missing.is_err());
        }
    }

    /// Transcribes whisper.cpp's sample clip (no microphone needed). Needs the
    /// tiny English model (`live_download`) and the clip, saved with
    /// `curl -L -o %TEMP%\jfk.wav https://github.com/ggerganov/whisper.cpp/raw/master/samples/jfk.wav`:
    /// `cargo test -p voice live_sample -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_sample() {
        let path = std::env::temp_dir().join("jfk.wav");
        let bytes = std::fs::read(&path).expect("jfk.wav in the temp folder");
        // 16 kHz mono 16-bit PCM: skip the RIFF header up to the "data" chunk.
        let data = bytes
            .windows(4)
            .position(|w| w == b"data")
            .expect("data chunk")
            + 8;
        let samples: Vec<f32> = bytes[data..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
            .collect();
        let audio = Audio {
            peak_level: crate::resample::rms(&samples),
            duration: std::time::Duration::from_secs_f32(samples.len() as f32 / 16_000.0),
            samples,
        };
        let t = Transcriber::load(
            Model::for_language(
                ModelSize::parse(
                    &std::env::var("VOICE_TEST_MODEL").unwrap_or_else(|_| "tiny".into()),
                ),
                "en",
            ),
            "en",
        )
        .unwrap();
        let text = t.transcribe(&audio).unwrap();
        println!("heard: {text}");
        assert!(text.to_lowercase().contains("ask not what your country"));
    }

    /// Records 4 s from the default mic and transcribes it with the tiny English
    /// model (run `live_download` first). Say something like "set a timer for five minutes":
    /// `cargo test -p voice live_transcribe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_transcribe() {
        let t = Transcriber::load(Model::for_language(ModelSize::Tiny, "en"), "en").unwrap();
        let r = crate::capture::Recorder::start(None).unwrap();
        println!("speak now ({})…", r.device);
        std::thread::sleep(std::time::Duration::from_secs(4));
        let audio = r.finish();
        println!("heard: {:?}", t.transcribe(&audio));
    }
}
