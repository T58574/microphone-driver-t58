use crate::config::{lin_to_db, SAMPLE_RATE};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationResult {
    pub noise_floor_db: f32,
    pub detected_mains_hz: f32,
    pub tonal_peaks_hz: Vec<f32>,
    pub recommended_expander_db: f32,
    pub recommended_pre_gain_db: f32,
}

/// Collects ~2.5 seconds of room silence and performs Welch-averaged 8192-point FFT
/// analysis to detect AC mains hum (50 vs 60 Hz) and narrowband interference peaks.
pub struct SilenceCalibrator {
    buffer: Vec<f32>,
    target_samples: usize,
    active: bool,
}

impl SilenceCalibrator {
    pub fn new(duration_secs: f32) -> Self {
        let target = ((SAMPLE_RATE as f32) * duration_secs.clamp(1.0, 5.0)) as usize;
        Self {
            buffer: Vec::with_capacity(target),
            target_samples: target,
            active: false,
        }
    }

    pub fn start(&mut self) {
        self.buffer.clear();
        self.active = true;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn progress(&self) -> f32 {
        if !self.active {
            return 0.0;
        }
        (self.buffer.len() as f32 / self.target_samples as f32).clamp(0.0, 1.0)
    }

    /// Feed raw input samples. Returns `Some(CalibrationResult)` once finished.
    pub fn push(&mut self, samples: &[f32]) -> Option<CalibrationResult> {
        if !self.active {
            return None;
        }
        let rem = self.target_samples.saturating_sub(self.buffer.len());
        let take = rem.min(samples.len());
        self.buffer.extend_from_slice(&samples[..take]);
        if self.buffer.len() >= self.target_samples {
            self.active = false;
            Some(self.analyze())
        } else {
            None
        }
    }

    fn analyze(&self) -> CalibrationResult {
        let n = self.buffer.len();
        if n < 8192 {
            return CalibrationResult {
                noise_floor_db: -50.0,
                detected_mains_hz: 50.0,
                tonal_peaks_hz: Vec::new(),
                recommended_expander_db: -46.0,
                recommended_pre_gain_db: 12.0,
            };
        }

        let rms = (self.buffer.iter().map(|x| x * x).sum::<f32>() / n as f32).sqrt();
        let noise_floor_db = lin_to_db(rms);

        const FFT_SIZE: usize = 8192;
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);

        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (FFT_SIZE - 1) as f32).cos()))
            .collect();

        let bins = FFT_SIZE / 2 + 1;
        let mut psd = vec![0.0_f64; bins];
        let mut count = 0usize;
        let mut work = vec![Complex::new(0.0_f32, 0.0_f32); FFT_SIZE];

        let mut offset = 0;
        while offset + FFT_SIZE <= n {
            for i in 0..FFT_SIZE {
                work[i] = Complex::new(self.buffer[offset + i] * window[i], 0.0);
            }
            fft.process(&mut work);
            let norm = 1.0 / (FFT_SIZE as f64 * 0.5);
            for k in 0..bins {
                let mag = (work[k].norm() as f64) * norm;
                psd[k] += mag * mag;
            }
            count += 1;
            offset += FFT_SIZE / 2;
        }

        let inv_count = 1.0 / (count.max(1) as f64);
        let mag_db: Vec<f32> = psd
            .iter()
            .map(|&p| lin_to_db((p * inv_count).sqrt() as f32))
            .collect();

        let bin_hz = SAMPLE_RATE as f32 / FFT_SIZE as f32;

        // Compare 50 Hz harmonic stack energy vs 60 Hz harmonic stack energy
        let band_energy = |freq: f32| -> f32 {
            let center = (freq / bin_hz).round() as isize;
            let lo = (center - 1).max(1) as usize;
            let hi = (center + 1).min((bins - 1) as isize) as usize;
            mag_db[lo..=hi]
                .iter()
                .copied()
                .fold(-120.0_f32, f32::max)
        };

        let score_50 = band_energy(50.0) + band_energy(100.0) + band_energy(150.0) + band_energy(200.0);
        let score_60 = band_energy(60.0) + band_energy(120.0) + band_energy(180.0) + band_energy(240.0);
        let detected_mains_hz = if score_60 > score_50 + 3.0 { 60.0 } else { 50.0 };

        // Detect extra tonal peaks (> 10 dB above local median) between 90 Hz and 8000 Hz
        let mut peaks: Vec<(f32, f32)> = Vec::new();
        let min_bin = (90.0 / bin_hz) as usize;
        let max_bin = ((8000.0 / bin_hz) as usize).min(bins - 16);

        for k in min_bin..max_bin {
            if mag_db[k] > mag_db[k - 1] && mag_db[k] > mag_db[k + 1] && mag_db[k] > -72.0 {
                let lo = k.saturating_sub(12);
                let hi = (k + 12).min(bins - 1);
                let mut local: Vec<f32> = mag_db[lo..=hi].to_vec();
                local.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let med = local[local.len() / 2];
                let prominence = mag_db[k] - med;
                if prominence > 10.0 {
                    let freq = k as f32 * bin_hz;
                    // Ignore mains harmonics already handled by the harmonic bank
                    let is_mains_harmonic = (1..=6).any(|h| (freq - detected_mains_hz * h as f32).abs() < 8.0);
                    if !is_mains_harmonic {
                        peaks.push((freq, prominence));
                    }
                }
            }
        }

        peaks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let tonal_peaks_hz: Vec<f32> = peaks.into_iter().take(4).map(|(f, _)| f).collect();

        // Keep pre-gain sensible based on noise floor so we don't clip
        let recommended_pre_gain_db = if noise_floor_db < -50.0 {
            14.0
        } else if noise_floor_db < -42.0 {
            12.0
        } else {
            8.0
        };

        // After DeepFilterNet removes ~25-35 dB of noise, expander sits comfortably at -46..-42 dB
        let recommended_expander_db = -46.0;

        CalibrationResult {
            noise_floor_db,
            detected_mains_hz,
            tonal_peaks_hz,
            recommended_expander_db,
            recommended_pre_gain_db,
        }
    }
}
