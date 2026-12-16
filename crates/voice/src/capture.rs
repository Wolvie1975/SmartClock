//! Microphone capture for push-to-talk.
//!
//! [`Recorder::start`] opens the input stream; the audio thread downmixes each
//! block to mono and appends it to a buffer, and publishes the block's level for
//! the meter. [`Recorder::finish`] stops the stream and returns 16 kHz mono audio
//! for Whisper. Nothing is written to disk.

use crate::resample::{resample, rms, to_mono};
use crate::WHISPER_RATE;
use anyhow::Context;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Longest recording kept; anything after this is dropped. Clock requests are short.
pub const MAX_SECONDS: u32 = 30;

/// Names of the microphones on this machine, for the Settings picker.
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    match host.input_devices() {
        Ok(devices) => devices.map(|d| d.to_string()).collect(),
        Err(e) => {
            tracing::warn!("listing microphones failed: {e}");
            Vec::new()
        }
    }
}

/// The named microphone, or the system default when `name` is `None`, empty,
/// or no longer connected.
fn pick_device(name: Option<&str>) -> anyhow::Result<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
        if let Ok(mut devices) = host.input_devices() {
            if let Some(d) = devices.find(|d| d.to_string() == name) {
                return Ok(d);
            }
        }
        tracing::warn!("microphone {name:?} not found; using the default");
    }
    host.default_input_device().context("no microphone found")
}

struct Shared {
    /// Mono samples at the device rate.
    samples: Mutex<Vec<f32>>,
    /// Level of the latest block, as `f32` bits (for the meter).
    level: AtomicU32,
}

/// What was recorded, ready for Whisper.
#[derive(Debug, Clone)]
pub struct Audio {
    /// Mono samples at [`WHISPER_RATE`].
    pub samples: Vec<f32>,
    pub duration: Duration,
    /// Highest block level seen; near zero means the mic picked up nothing.
    pub peak_level: f32,
}

/// A recording in progress. Dropping it stops the microphone.
pub struct Recorder {
    stream: cpal::Stream,
    shared: Arc<Shared>,
    rate: u32,
    started: Instant,
    peak: f32,
    /// Microphone name, for the status line.
    pub device: String,
}

impl Recorder {
    /// Open the microphone (`None` = system default) and start recording.
    pub fn start(device: Option<&str>) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared {
            samples: Mutex::new(Vec::new()),
            level: AtomicU32::new(0),
        });
        let sink = shared.clone();
        let mut limit = None;
        let MonoStream { stream, rate, name } = open_mono(device, move |mono, rate| {
            sink.level.store(rms(mono).to_bits(), Ordering::Relaxed);
            let limit = *limit.get_or_insert((rate * MAX_SECONDS) as usize);
            // The UI thread only takes this lock briefly, at the end of a recording.
            if let Ok(mut buf) = sink.samples.lock() {
                let room = limit.saturating_sub(buf.len());
                buf.extend_from_slice(&mono[..mono.len().min(room)]);
            }
        })?;
        tracing::info!(device = %name, rate, "recording started");
        Ok(Self {
            stream,
            shared,
            rate,
            started: Instant::now(),
            peak: 0.0,
            device: name,
        })
    }

    /// Current input level, 0.0–1.0 (scaled up for display; speech is quiet).
    pub fn level(&mut self) -> f32 {
        let raw = f32::from_bits(self.shared.level.load(Ordering::Relaxed));
        self.peak = self.peak.max(raw);
        (raw * 4.0).min(1.0)
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Stop recording and return the audio at 16 kHz mono.
    pub fn finish(mut self) -> Audio {
        self.level();
        let _ = self.stream.pause();
        let duration = self.started.elapsed();
        let raw = std::mem::take(&mut *self.shared.samples.lock().expect("samples"));
        let peak_level = self.peak.max(rms(&raw));
        Audio {
            samples: resample(&raw, self.rate, WHISPER_RATE),
            duration,
            peak_level,
        }
    }
}

/// An open input stream that hands each block to a callback as mono samples.
pub(crate) struct MonoStream {
    pub stream: cpal::Stream,
    /// Sample rate of the blocks.
    pub rate: u32,
    /// Microphone name.
    pub name: String,
}

/// Open the microphone (`None` = system default) and call `on_block(mono, rate)` on the
/// audio thread for every block. The stream runs until it's dropped.
pub(crate) fn open_mono(
    device: Option<&str>,
    on_block: impl FnMut(&[f32], u32) + Send + 'static,
) -> anyhow::Result<MonoStream> {
    let device = pick_device(device)?;
    let name = device.to_string();
    let supported = device
        .default_input_config()
        .with_context(|| format!("microphone {name:?} has no usable format"))?;
    let config = supported.config();
    let rate = config.sample_rate;
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, on_block)?,
        cpal::SampleFormat::I16 => build::<i16>(&device, config, on_block)?,
        cpal::SampleFormat::U16 => build::<u16>(&device, config, on_block)?,
        cpal::SampleFormat::I32 => build::<i32>(&device, config, on_block)?,
        other => anyhow::bail!("unsupported microphone sample format {other:?}"),
    };
    stream
        .play()
        .with_context(|| format!("starting microphone {name:?}"))?;
    Ok(MonoStream { stream, rate, name })
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut on_block: impl FnMut(&[f32], u32) + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let rate = config.sample_rate;
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _| {
            let block: Vec<f32> = data.iter().map(|s| s.to_sample::<f32>()).collect();
            on_block(&to_mono(&block, channels), rate);
        },
        |e| tracing::warn!("microphone stream error: {e}"),
        None,
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records from the default microphone (speak during it):
    /// `cargo test -p voice live_record -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_record() {
        println!("microphones: {:?}", input_devices());
        let mut r = Recorder::start(None).unwrap();
        println!("recording 3 s from {} — say something", r.device);
        while r.elapsed() < Duration::from_secs(3) {
            let bar = "#".repeat((r.level() * 40.0) as usize);
            println!("{bar}");
            std::thread::sleep(Duration::from_millis(150));
        }
        let audio = r.finish();
        println!(
            "{} samples at 16 kHz ({:?}), peak level {:.3}",
            audio.samples.len(),
            audio.duration,
            audio.peak_level
        );
        assert!(audio.samples.len() > 40_000);
    }
}
