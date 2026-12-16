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
//! - [`wake`]: the user's wake phrase, and a listener that hears it and records the request.
//! - [`mfcc`]: the speech features the wake word is matched on.

pub mod capture;
pub mod mfcc;
pub mod models;
pub mod resample;
pub mod speak;
pub mod transcribe;
pub mod wake;

/// The sample rate Whisper (and the wake-word detector) expects.
pub const WHISPER_RATE: u32 = 16_000;
