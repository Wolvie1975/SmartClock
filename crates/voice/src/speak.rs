//! Spoken replies through the system voice: WinRT speech synthesis on Windows,
//! speech-dispatcher on Linux. Nothing to download; the OS supplies the voices.
//!
//! [`Speaker`] isn't meant to cross threads (the `tts` handle is `Rc`-based);
//! keep it on the UI thread. `speak` returns at once and the OS plays the audio.

use anyhow::Context;

/// A system voice, for the Settings picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceInfo {
    pub id: String,
    pub name: String,
    pub language: String,
}

/// Reply speeds offered in Settings.
pub const SPEEDS: [f32; 3] = [0.9, 1.0, 1.2];

pub struct Speaker {
    tts: tts::Tts,
    /// The system's own voice, for "system default" after another was chosen.
    default_voice: Option<String>,
}

impl Speaker {
    pub fn new() -> anyhow::Result<Self> {
        let tts = tts::Tts::default().context("the system speech voice isn't available")?;
        let default_voice = tts.voice().ok().flatten().map(|v| v.id());
        Ok(Self { tts, default_voice })
    }

    pub fn voices(&self) -> Vec<VoiceInfo> {
        match self.tts.voices() {
            Ok(v) => v
                .iter()
                .map(|v| VoiceInfo {
                    id: v.id(),
                    name: v.name(),
                    language: v.language().to_string(),
                })
                .collect(),
            Err(e) => {
                tracing::warn!("listing system voices failed: {e}");
                Vec::new()
            }
        }
    }

    /// Use the voice with this id (empty: the system default); an unknown id keeps the
    /// current voice.
    pub fn set_voice(&mut self, id: &str) {
        let id = match (id.trim(), &self.default_voice) {
            ("", Some(default)) => default.clone(),
            ("", None) => return,
            (id, _) => id.to_string(),
        };
        let id = id.as_str();
        let Ok(voices) = self.tts.voices() else {
            return;
        };
        match voices.iter().find(|v| v.id() == id) {
            Some(v) => {
                if let Err(e) = self.tts.set_voice(v) {
                    tracing::warn!("choosing voice {id:?} failed: {e}");
                }
            }
            None => tracing::warn!("voice {id:?} not found; keeping the current one"),
        }
    }

    /// Speaking speed as a multiple of the voice's normal rate (0.9, 1.0, 1.2…).
    pub fn set_speed(&mut self, multiple: f32) {
        let rate =
            (self.tts.normal_rate() * multiple).clamp(self.tts.min_rate(), self.tts.max_rate());
        if let Err(e) = self.tts.set_rate(rate) {
            tracing::warn!("setting the speech rate failed: {e}");
        }
    }

    /// Say `text`, cutting off anything still being spoken.
    pub fn speak(&mut self, text: &str) -> anyhow::Result<()> {
        let text = for_speech(text);
        if text.is_empty() {
            return Ok(());
        }
        self.tts.speak(text, true).context("speaking failed")?;
        Ok(())
    }

    pub fn stop(&mut self) {
        let _ = self.tts.stop();
    }

    /// Best effort: on Windows this can stay `true` after speech ends, so don't wait on it.
    pub fn is_speaking(&self) -> bool {
        self.tts.is_speaking().unwrap_or(false)
    }
}

/// Tidy a reply for reading aloud: drop the clock's separators and stray
/// formatting characters that voices read out literally.
pub fn for_speech(text: &str) -> String {
    let cleaned: String = text
        .replace("  ·  ", ". ")
        .replace(" · ", ", ")
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '#' | '`'))
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_text() {
        assert_eq!(
            for_speech("Alarm set  ·  **7:00 AM** · weekdays\n"),
            "Alarm set. 7:00 AM, weekdays"
        );
        assert_eq!(for_speech("   "), "");
    }

    /// Speaks through the system voice:
    /// `cargo test -p voice live_speak -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_speak() {
        let mut s = Speaker::new().unwrap();
        for v in s.voices() {
            println!("{} | {} | {}", v.id, v.name, v.language);
        }
        s.set_speed(1.0);
        s.speak("Your pasta timer is done.").unwrap();
        // Windows doesn't report the end of speech without a message loop, so just wait.
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}
