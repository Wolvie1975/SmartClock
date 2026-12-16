//! Sample-rate conversion to [`WHISPER_RATE`](crate::WHISPER_RATE).
//!
//! Speech sits well below 8 kHz, so a box low-pass (averaging the input samples
//! that fall into each output sample) followed by linear interpolation is enough
//! for recognition, with no extra dependency.

/// Downmix interleaved frames to mono by averaging the channels.
pub fn to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    let channels = channels.max(1);
    if channels == 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|f| f.iter().sum::<f32>() / f.len() as f32)
        .collect()
}

/// Resample mono audio from `from_rate` to `to_rate`.
pub fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return input.to_vec();
    }
    let step = from_rate as f64 / to_rate as f64; // input samples per output sample
    let out_len = ((input.len() as f64) / step).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * step;
        if step > 1.0 {
            // Downsampling: average the input window this output sample covers.
            let start = pos.floor() as usize;
            let end = ((pos + step).ceil() as usize)
                .min(input.len())
                .max(start + 1);
            let window = &input[start..end];
            out.push(window.iter().sum::<f32>() / window.len() as f32);
        } else {
            // Upsampling: linear interpolation.
            let a = pos.floor() as usize;
            let b = (a + 1).min(input.len() - 1);
            let t = (pos - a as f64) as f32;
            out.push(input[a] * (1.0 - t) + input[b] * t);
        }
    }
    out
}

/// Root-mean-square level of a block, 0.0 (silence) up to about 1.0 (full scale).
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine(freq: f32, rate: u32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| (TAU * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    /// Zero crossings per second, which is twice the frequency of a sine.
    fn crossings_per_sec(s: &[f32], rate: u32) -> f32 {
        let n = s
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        n as f32 / (s.len() as f32 / rate as f32)
    }

    #[test]
    fn downmix() {
        assert_eq!(to_mono(&[1.0, 0.0, 0.5, 0.5], 2), [0.5, 0.5]);
        assert_eq!(to_mono(&[0.25, 0.5], 1), [0.25, 0.5]);
    }

    #[test]
    fn common_rates_keep_length_and_pitch() {
        for rate in [48_000, 44_100, 22_050, 8_000] {
            let input = sine(440.0, rate, 1.0);
            let out = resample(&input, rate, 16_000);
            assert!(
                (out.len() as i64 - 16_000).abs() <= 1,
                "{rate}: {}",
                out.len()
            );
            let f = crossings_per_sec(&out, 16_000) / 2.0;
            assert!((f - 440.0).abs() < 5.0, "{rate}: {f} Hz");
        }
    }

    #[test]
    fn level_and_edges() {
        assert_eq!(resample(&[], 48_000, 16_000), Vec::<f32>::new());
        assert_eq!(resample(&[0.5; 4], 16_000, 16_000), [0.5; 4]);
        // A constant (DC) level survives downsampling unchanged.
        assert!(resample(&[0.3; 4800], 48_000, 16_000)
            .iter()
            .all(|s| (s - 0.3).abs() < 1e-6));
        assert_eq!(rms(&[]), 0.0);
        let r = rms(&sine(100.0, 16_000, 1.0));
        assert!((r - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
    }
}
