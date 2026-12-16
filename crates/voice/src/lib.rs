//! Voice (DEVELOPMENT.md section 11): microphone capture, local speech-to-text,
//! spoken replies and the wake word.
//!
//! Privacy rule: audio never leaves the device and is never saved. The text
//! recognized from it is handled exactly like typed text.
//!
//! - [`capture`]: record from a microphone while the user holds the talk control.
//! - [`resample`]: convert what was recorded to 16 kHz mono for Whisper.
//! - [`models`]: Whisper model files and their one-time download.
//! - [`transcribe`]: local speech-to-text with Whisper.
//! - [`speak`]: spoken replies through the system voice.

pub mod capture;
pub mod models;
pub mod resample;
pub mod speak;
pub mod transcribe;

/// The sample rate Whisper (and the wake-word detector) expects.
pub const WHISPER_RATE: u32 = 16_000;
