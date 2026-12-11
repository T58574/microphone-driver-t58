pub mod biquad;
pub mod calibrator;
pub mod config;
pub mod dehum;
pub mod denoiser;
pub mod dynamics;
pub mod exciter;
pub mod meters;

use anyhow::Result;
use biquad::{ButterworthHpf4, VoiceEq};
use calibrator::{CalibrationResult, SilenceCalibrator};
use config::{db_to_lin, lin_to_db, DspConfig, FRAME_SIZE, SAMPLE_RATE};
use dehum::DeHumBank;
use denoiser::NeuralDenoiser;
use dynamics::{BroadcastCompressor, DeEsser, LookaheadLimiter, SoftExpander};
use exciter::HarmonicExciter;
use meters::AtomicMeters;
use std::sync::Arc;
use std::time::Instant;

/// End-to-end 48 kHz real-time voice enhancement processor.
/// Operates on fixed 480-sample (10 ms) mono f32 frames with zero heap allocations
/// on the audio processing path.
pub struct MicProcessor {
    cfg: DspConfig,
    hpf: ButterworthHpf4,
    dehum: DeHumBank,
    denoiser: NeuralDenoiser,
    expander: SoftExpander,
    exciter: HarmonicExciter,
    eq: VoiceEq,
    deesser: DeEsser,
    compressor: BroadcastCompressor,
    limiter: LookaheadLimiter,
    calibrator: SilenceCalibrator,
    dry_scratch: [f32; FRAME_SIZE],
    wet_mix: f32,
    meters: Option<Arc<AtomicMeters>>,
}

impl MicProcessor {
    pub fn new(cfg: DspConfig, meters: Option<Arc<AtomicMeters>>) -> Result<Self> {
        let sr = SAMPLE_RATE as f64;
        let sr_f = SAMPLE_RATE as f32;
        let hpf = ButterworthHpf4::new(sr, cfg.hpf_freq_hz as f64);
        let dehum = DeHumBank::new(
            sr,
            cfg.mains_freq_hz,
            cfg.dehum_harmonics,
            cfg.dehum_q,
            &cfg.extra_notch_freqs_hz,
        );
        let denoiser = NeuralDenoiser::new(
            cfg.denoiser_mode,
            cfg.df_atten_lim_db,
            cfg.df_post_filter_beta,
        )?;
        let expander = SoftExpander::new(sr_f, cfg.expander_threshold_db, cfg.expander_ratio);
        let exciter = HarmonicExciter::new(sr, cfg.exciter_air, cfg.exciter_warmth);
        let eq = VoiceEq::new(
            sr,
            cfg.eq_warmth_db,
            cfg.eq_debox_db,
            cfg.eq_presence_db,
            cfg.eq_air_db,
        );
        let deesser = DeEsser::new(sr_f, cfg.deesser_threshold_db, cfg.deesser_max_reduction_db);
        let compressor = BroadcastCompressor::new(
            sr_f,
            cfg.comp_threshold_db,
            cfg.comp_ratio,
            cfg.comp_makeup_db,
        );
        let limiter = LookaheadLimiter::new(sr_f, cfg.limiter_ceiling_db);
        let wet_mix = if cfg.enabled { 1.0 } else { 0.0 };

        Ok(Self {
            cfg,
            hpf,
            dehum,
            denoiser,
            expander,
            exciter,
            eq,
            deesser,
            compressor,
            limiter,
            calibrator: SilenceCalibrator::new(2.5),
            dry_scratch: [0.0; FRAME_SIZE],
            wet_mix,
            meters,
        })
    }

    pub fn config(&self) -> &DspConfig {
        &self.cfg
    }

    pub fn update_config(&mut self, cfg: DspConfig) -> Result<()> {
        let sr = SAMPLE_RATE as f64;
        self.hpf.configure(sr, cfg.hpf_freq_hz as f64);
        self.dehum.configure(
            sr,
            cfg.mains_freq_hz,
            cfg.dehum_harmonics,
            cfg.dehum_q,
            &cfg.extra_notch_freqs_hz,
        );
        self.denoiser.set_mode(cfg.denoiser_mode)?;
        self.denoiser
            .set_df_params(cfg.df_atten_lim_db, cfg.df_post_filter_beta);
        self.expander
            .configure(cfg.expander_threshold_db, cfg.expander_ratio);
        self.exciter.configure(cfg.exciter_air, cfg.exciter_warmth);
        self.eq.configure(
            sr,
            cfg.eq_warmth_db,
            cfg.eq_debox_db,
            cfg.eq_presence_db,
            cfg.eq_air_db,
        );
        self.deesser
            .configure(cfg.deesser_threshold_db, cfg.deesser_max_reduction_db);
        self.compressor
            .configure(cfg.comp_threshold_db, cfg.comp_ratio, cfg.comp_makeup_db);
        self.limiter.configure(cfg.limiter_ceiling_db);
        self.cfg = cfg;
        Ok(())
    }

    pub fn start_calibration(&mut self) {
        self.calibrator.start();
        if let Some(m) = &self.meters {
            m.set_calibration_progress(Some(0.0));
        }
    }

    pub fn reset(&mut self) {
        self.hpf.reset();
        self.dehum.reset();
        self.denoiser.reset();
        self.expander.reset();
        self.exciter.reset();
        self.eq.reset();
        self.deesser.reset();
        self.compressor.reset();
        self.limiter.reset();
    }

    /// Process a single 480-sample (10 ms @ 48 kHz) mono audio frame in-place.
    /// Returns `Some(CalibrationResult)` on the frame where silence auto-calibration finishes.
    pub fn process_frame(&mut self, frame: &mut [f32; FRAME_SIZE]) -> Option<CalibrationResult> {
        let t0 = Instant::now();

        // Measure raw input level & copy dry signal for click-free bypass crossfade
        let (in_rms_db, in_peak_db) = measure_levels(frame);
        self.dry_scratch.copy_from_slice(frame);

        let mut cal_done = None;
        if self.calibrator.is_active() {
            cal_done = self.calibrator.push(&self.dry_scratch);
            if let Some(m) = &self.meters {
                if cal_done.is_some() {
                    m.set_calibration_progress(None);
                } else {
                    m.set_calibration_progress(Some(self.calibrator.progress()));
                }
            }
            if let Some(ref res) = cal_done {
                let mut updated = self.cfg.clone();
                updated.mains_freq_hz = res.detected_mains_hz;
                updated.extra_notch_freqs_hz = res.tonal_peaks_hz.clone();
                updated.pre_gain_db = res.recommended_pre_gain_db;
                updated.expander_threshold_db = res.recommended_expander_db;
                let _ = self.update_config(updated);
            }
        }

        let target_wet = if self.cfg.enabled { 1.0_f32 } else { 0.0_f32 };
        let mut lsnr_db = 0.0_f32;
        let mut gr_db = 0.0_f32;

        if self.cfg.enabled || self.wet_mix > 0.001 {
            // 1. Subsonic HPF + AC mains harmonic de-hum BEFORE pre-gain & neural denoiser
            if self.cfg.hpf_enabled {
                self.hpf.process_block(frame);
            }
            if self.cfg.dehum_enabled {
                self.dehum.process_block(frame);
            }

            // 2. Input pre-gain (puts quiet analog mics into neural denoiser's trained sweet spot)
            let pre_gain = db_to_lin(self.cfg.pre_gain_db);
            if (pre_gain - 1.0).abs() > 1e-4 {
                for s in frame.iter_mut() {
                    *s = (*s * pre_gain).clamp(-0.98, 0.98);
                }
            }

            // 3. Neural Denoiser + Dereverb (Full DeepFilterNet3 or RNNoise)
            lsnr_db = self.denoiser.process_frame(frame);

            // 4. Soft Noise Expander (polishes silence floors cleanly)
            if self.cfg.expander_enabled {
                self.expander.process_block(frame);
            }

            // 4.5. Studio Harmonic Exciter (synthesizes clean highs & chest warmth on clean voice)
            if self.cfg.exciter_enabled {
                self.exciter.process_block(frame);
            }

            // 5. Studio 5-Band Voice Sculpting EQ
            if self.cfg.eq_enabled {
                self.eq.process_block(frame);
            }

            // 6. Split-band De-Esser
            if self.cfg.deesser_enabled {
                self.deesser.process_block(frame);
            }

            // 7. Broadcast Vocal Compressor
            if self.cfg.compressor_enabled {
                self.compressor.process_block(frame);
                gr_db = self.compressor.last_gain_reduction_db();
            }

            // 8. Output Trim + Lookahead True-Peak Limiter
            let out_gain = db_to_lin(self.cfg.output_gain_db);
            if (out_gain - 1.0).abs() > 1e-4 {
                for s in frame.iter_mut() {
                    *s *= out_gain;
                }
            }
            self.limiter.process_block(frame);
        }

        // Click-free 10ms linear crossfade when toggling bypass
        if (self.wet_mix - target_wet).abs() > 1e-4 {
            let start = self.wet_mix;
            let step = (target_wet - start) / (FRAME_SIZE as f32);
            for i in 0..FRAME_SIZE {
                let w = start + step * (i as f32);
                frame[i] = frame[i] * w + self.dry_scratch[i] * (1.0 - w);
            }
            self.wet_mix = target_wet;
        } else if !self.cfg.enabled {
            frame.copy_from_slice(&self.dry_scratch);
        }

        if let Some(m) = &self.meters {
            let (out_rms_db, out_peak_db) = measure_levels(frame);
            let elapsed_us = t0.elapsed().as_secs_f32() * 1_000_000.0;
            m.update_frame(
                in_rms_db,
                in_peak_db,
                out_rms_db,
                out_peak_db,
                gr_db,
                lsnr_db,
                elapsed_us,
            );
        }

        cal_done
    }
}

#[inline]
fn measure_levels(buf: &[f32]) -> (f32, f32) {
    let mut sum_sq = 0.0_f32;
    let mut peak = 0.0_f32;
    for &x in buf {
        let a = x.abs();
        if a > peak {
            peak = a;
        }
        sum_sq += x * x;
    }
    let rms = (sum_sq / (buf.len().max(1) as f32)).sqrt();
    (lin_to_db(rms), lin_to_db(peak))
}
