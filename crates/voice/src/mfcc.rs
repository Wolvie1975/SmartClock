//! MFCC features for the wake word: 25 ms frames every 10 ms of 16 kHz audio.
//!
//! The standard recipe: pre-emphasis, Hamming window, power spectrum, 26 mel bands,
//! log, DCT. The first coefficient (overall loudness) is dropped, so a phrase matches
//! whether it's said softly or loudly.

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::f32::consts::PI;
use std::sync::Arc;

/// Samples between frames (10 ms).
pub const HOP: usize = 160;
/// Samples per frame (25 ms).
pub const FRAME: usize = 400;
/// Coefficients kept per frame (2nd to 14th).
pub const COEFFS: usize = 13;
const NFFT: usize = 512;
const MELS: usize = 26;
const RATE: f32 = 16_000.0;
const PRE_EMPHASIS: f32 = 0.97;

pub type Feature = [f32; COEFFS];

/// One frame: its features and its level (RMS), for telling speech from quiet.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub feature: Feature,
    pub level: f32,
}

/// Streaming MFCC extractor; feed it audio in any block size.
pub struct Mfcc {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// Per mel band: (FFT bin, weight).
    filters: Vec<Vec<(usize, f32)>>,
    /// DCT rows for coefficients 1..=COEFFS.
    dct: Vec<[f32; MELS]>,
    buf: Vec<Complex<f32>>,
    /// Pre-emphasized samples not yet framed.
    tail: Vec<f32>,
    prev: f32,
}

impl Default for Mfcc {
    fn default() -> Self {
        Self::new()
    }
}

impl Mfcc {
    pub fn new() -> Self {
        let window = (0..FRAME)
            .map(|i| 0.54 - 0.46 * (2.0 * PI * i as f32 / (FRAME - 1) as f32).cos())
            .collect();
        let mel = |hz: f32| 2595.0 * (1.0 + hz / 700.0).log10();
        let hz = |mel: f32| 700.0 * (10f32.powf(mel / 2595.0) - 1.0);
        let (lo, hi) = (mel(20.0), mel(7_600.0));
        let bins: Vec<usize> = (0..MELS + 2)
            .map(|i| {
                let f = hz(lo + (hi - lo) * i as f32 / (MELS + 1) as f32);
                ((NFFT + 1) as f32 * f / RATE).floor() as usize
            })
            .collect();
        let filters = (0..MELS)
            .map(|m| {
                let (a, b, c) = (bins[m], bins[m + 1], bins[m + 2]);
                let mut f = Vec::new();
                for k in a..c {
                    let w = if k < b {
                        (k - a) as f32 / (b - a).max(1) as f32
                    } else {
                        (c - k) as f32 / (c - b).max(1) as f32
                    };
                    if w > 0.0 {
                        f.push((k, w));
                    }
                }
                f
            })
            .collect();
        let dct = (1..=COEFFS)
            .map(|i| {
                let mut row = [0.0; MELS];
                for (j, r) in row.iter_mut().enumerate() {
                    *r = (PI * i as f32 * (j as f32 + 0.5) / MELS as f32).cos();
                }
                row
            })
            .collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(NFFT),
            window,
            filters,
            dct,
            buf: vec![Complex::default(); NFFT],
            tail: Vec::new(),
            prev: 0.0,
        }
    }

    /// Feed 16 kHz samples; completed frames are appended to `out`.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<Frame>) {
        for &s in samples {
            self.tail.push(s - PRE_EMPHASIS * self.prev);
            self.prev = s;
        }
        let mut start = 0;
        while self.tail.len() - start >= FRAME {
            out.push(self.frame(start));
            start += HOP;
        }
        self.tail.drain(..start);
    }

    /// Features of a whole clip.
    pub fn of(samples: &[f32]) -> Vec<Frame> {
        let mut out = Vec::new();
        Mfcc::new().push(samples, &mut out);
        out
    }

    fn frame(&mut self, start: usize) -> Frame {
        let frame = &self.tail[start..start + FRAME];
        let level = (frame.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt();
        for (i, c) in self.buf.iter_mut().enumerate() {
            let x = if i < FRAME {
                frame[i] * self.window[i]
            } else {
                0.0
            };
            *c = Complex::new(x, 0.0);
        }
        self.fft.process(&mut self.buf);
        let power: Vec<f32> = self.buf[..=NFFT / 2]
            .iter()
            .map(|c| c.norm_sqr() / NFFT as f32)
            .collect();
        let mut mels = [0.0f32; MELS];
        for (m, f) in self.filters.iter().enumerate() {
            let e: f32 = f.iter().map(|&(k, w)| power[k] * w).sum();
            mels[m] = e.max(1e-10).ln();
        }
        let mut feature = [0.0; COEFFS];
        for (c, row) in feature.iter_mut().zip(&self.dct) {
            *c = row.iter().zip(&mels).map(|(a, b)| a * b).sum();
        }
        Frame { feature, level }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_every_ten_ms() {
        let one_second = vec![0.1f32; 16_000];
        let frames = Mfcc::of(&one_second);
        assert_eq!(frames.len(), (16_000 - FRAME) / HOP + 1);
        // Streaming in odd block sizes gives the same frames.
        let mut m = Mfcc::new();
        let mut out = Vec::new();
        for block in one_second.chunks(333) {
            m.push(block, &mut out);
        }
        assert_eq!(out.len(), frames.len());
        assert!((out[50].feature[0] - frames[50].feature[0]).abs() < 1e-3);
    }

    #[test]
    fn different_sounds_differ() {
        let tone = |f: f32| -> Vec<f32> {
            (0..8_000)
                .map(|i| 0.3 * (2.0 * PI * f * i as f32 / 16_000.0).sin())
                .collect()
        };
        let a = Mfcc::of(&tone(300.0))[20].feature;
        let b = Mfcc::of(&tone(2_000.0))[20].feature;
        let d: f32 = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum();
        assert!(d > 1.0, "{d}");
    }
}
