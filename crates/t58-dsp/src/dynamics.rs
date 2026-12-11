use crate::biquad::Biquad;
use crate::config::{db_to_lin, lin_to_db};

/// Smooth soft-knee downward expander / noise gate with hold time.
/// Cleans subtle residual tails between words without chopping syllable onsets.
#[derive(Debug, Clone)]
pub struct SoftExpander {
    sr: f32,
    threshold_db: f32,
    ratio: f32,
    attack_coeff: f32,
    release_coeff: f32,
    hold_samples: usize,
    hold_counter: usize,
    env: f32,
    gain_smooth: f32,
}

impl SoftExpander {
    pub fn new(sr: f32, threshold_db: f32, ratio: f32) -> Self {
        let mut s = Self {
            sr,
            threshold_db,
            ratio,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            hold_samples: (sr * 0.180) as usize, // 180 ms hold prevents choppy inter-syllable gating
            hold_counter: 0,
            env: 0.0,
            gain_smooth: 1.0,
        };
        s.attack_coeff = (-1.0 / (0.001 * sr)).exp(); // 1 ms ultra-fast open
        s.release_coeff = (-1.0 / (0.220 * sr)).exp(); // 220 ms smooth close
        s.configure(threshold_db, ratio);
        s
    }

    pub fn configure(&mut self, threshold_db: f32, ratio: f32) {
        self.threshold_db = threshold_db.clamp(-80.0, -10.0);
        self.ratio = ratio.clamp(1.0, 10.0);
        self.hold_samples = (self.sr * 0.180) as usize;
    }

    pub fn reset(&mut self) {
        self.env = 0.0;
        self.gain_smooth = 1.0;
        self.hold_counter = 0;
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        let env_att = (-1.0 / (0.005 * self.sr)).exp();
        let env_rel = (-1.0 / (0.050 * self.sr)).exp();
        let knee = 6.0_f32;
        let max_atten_db = -36.0_f32;

        for s in buf.iter_mut() {
            let x = s.abs();
            if x > self.env {
                self.env = env_att * self.env + (1.0 - env_att) * x;
            } else {
                self.env = env_rel * self.env + (1.0 - env_rel) * x;
            }

            let level_db = lin_to_db(self.env);
            let target_gain_db = if level_db >= self.threshold_db + knee * 0.5 {
                self.hold_counter = self.hold_samples;
                0.0
            } else if self.hold_counter > 0 {
                self.hold_counter -= 1;
                0.0
            } else {
                let under = (self.threshold_db - level_db).max(0.0);
                let red = -under * (self.ratio - 1.0);
                red.max(max_atten_db)
            };

            let target_gain = db_to_lin(target_gain_db);
            let coeff = if target_gain > self.gain_smooth {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.gain_smooth = coeff * self.gain_smooth + (1.0 - coeff) * target_gain;
            *s *= self.gain_smooth;
        }
    }
}

/// Split-band dynamic De-Esser targeting 5.5 - 9 kHz sibilance.
#[derive(Debug, Clone)]
pub struct DeEsser {
    sr: f32,
    sidechain_bp: Biquad,
    threshold_db: f32,
    max_reduction_db: f32,
    env: f32,
    gain_smooth: f32,
}

impl DeEsser {
    pub fn new(sr: f32, threshold_db: f32, max_reduction_db: f32) -> Self {
        let mut bp = Biquad::bypass();
        bp.set_bandpass(sr as f64, 6800.0, 1.4);
        Self {
            sr,
            sidechain_bp: bp,
            threshold_db,
            max_reduction_db,
            env: 0.0,
            gain_smooth: 1.0,
        }
    }

    pub fn configure(&mut self, threshold_db: f32, max_reduction_db: f32) {
        self.threshold_db = threshold_db.clamp(-50.0, -5.0);
        self.max_reduction_db = max_reduction_db.clamp(0.0, 18.0);
    }

    pub fn reset(&mut self) {
        self.sidechain_bp.reset();
        self.env = 0.0;
        self.gain_smooth = 1.0;
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        let att = (-1.0 / (0.0015 * self.sr)).exp();
        let rel = (-1.0 / (0.045 * self.sr)).exp();
        let g_att = (-1.0 / (0.002 * self.sr)).exp();
        let g_rel = (-1.0 / (0.055 * self.sr)).exp();

        for s in buf.iter_mut() {
            let sib = self.sidechain_bp.process_sample(*s);
            let sib_abs = sib.abs();
            if sib_abs > self.env {
                self.env = att * self.env + (1.0 - att) * sib_abs;
            } else {
                self.env = rel * self.env + (1.0 - rel) * sib_abs;
            }

            let over_db = (lin_to_db(self.env) - self.threshold_db).max(0.0);
            let reduction_db = (over_db * 0.65).min(self.max_reduction_db);
            let target_gain = db_to_lin(-reduction_db);

            let c = if target_gain < self.gain_smooth { g_att } else { g_rel };
            self.gain_smooth = c * self.gain_smooth + (1.0 - c) * target_gain;

            // Subtract only the excess sibilant band energy for transparent de-essing
            let atten_sib = sib * (1.0 - self.gain_smooth);
            *s -= atten_sib;
        }
    }
}

/// Soft-knee broadcast vocal compressor.
#[derive(Debug, Clone)]
pub struct BroadcastCompressor {
    sr: f32,
    threshold_db: f32,
    ratio: f32,
    knee_db: f32,
    makeup_lin: f32,
    attack_coeff: f32,
    release_coeff: f32,
    env_db: f32,
    last_gr_db: f32,
}

impl BroadcastCompressor {
    pub fn new(sr: f32, threshold_db: f32, ratio: f32, makeup_db: f32) -> Self {
        let mut c = Self {
            sr,
            threshold_db,
            ratio,
            knee_db: 6.0,
            makeup_lin: 1.0,
            attack_coeff: (-1.0 / (0.008 * sr)).exp(),  // 8 ms
            release_coeff: (-1.0 / (0.115 * sr)).exp(), // 115 ms
            env_db: -96.0,
            last_gr_db: 0.0,
        };
        c.configure(threshold_db, ratio, makeup_db);
        c
    }

    pub fn configure(&mut self, threshold_db: f32, ratio: f32, makeup_db: f32) {
        self.threshold_db = threshold_db.clamp(-45.0, -3.0);
        self.ratio = ratio.clamp(1.0, 12.0);
        self.makeup_lin = db_to_lin(makeup_db.clamp(-6.0, 24.0));
        self.attack_coeff = (-1.0 / (0.008 * self.sr)).exp();
        self.release_coeff = (-1.0 / (0.115 * self.sr)).exp();
    }

    pub fn reset(&mut self) {
        self.env_db = -96.0;
        self.last_gr_db = 0.0;
    }

    pub fn last_gain_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        let half_knee = self.knee_db * 0.5;
        let inv_ratio = 1.0 / self.ratio;
        let mut max_gr = 0.0_f32;

        for s in buf.iter_mut() {
            let level_db = lin_to_db(s.abs());
            let c = if level_db > self.env_db {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.env_db = c * self.env_db + (1.0 - c) * level_db;

            let over = self.env_db - self.threshold_db;
            let gr_db = if over <= -half_knee {
                0.0
            } else if over >= half_knee {
                over * (1.0 - inv_ratio)
            } else {
                let x = over + half_knee;
                (1.0 - inv_ratio) * (x * x) / (2.0 * self.knee_db)
            };

            if gr_db > max_gr {
                max_gr = gr_db;
            }
            let gain = db_to_lin(-gr_db) * self.makeup_lin;
            *s *= gain;
        }
        self.last_gr_db = max_gr;
    }
}

/// 3 ms lookahead brickwall peak limiter with smooth release.
/// Guarantees zero harsh digital clipping even on sudden shouts or desk hits.
#[derive(Debug, Clone)]
pub struct LookaheadLimiter {
    delay: Vec<f32>,
    write_pos: usize,
    ceiling_lin: f32,
    gain: f32,
    release_coeff: f32,
}

impl LookaheadLimiter {
    pub fn new(sr: f32, ceiling_db: f32) -> Self {
        let delay_samples = ((sr * 0.003) as usize).max(16); // 3 ms lookahead (144 samples @ 48 kHz)
        Self {
            delay: vec![0.0; delay_samples],
            write_pos: 0,
            ceiling_lin: db_to_lin(ceiling_db.clamp(-12.0, -0.1)),
            gain: 1.0,
            release_coeff: (-1.0 / (0.060 * sr)).exp(),
        }
    }

    pub fn configure(&mut self, ceiling_db: f32) {
        self.ceiling_lin = db_to_lin(ceiling_db.clamp(-12.0, -0.1));
    }

    pub fn reset(&mut self) {
        self.delay.fill(0.0);
        self.write_pos = 0;
        self.gain = 1.0;
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        let len = self.delay.len();
        let ceil = self.ceiling_lin;

        for s in buf.iter_mut() {
            let input = *s;
            let delayed = self.delay[self.write_pos];
            self.delay[self.write_pos] = input;
            self.write_pos += 1;
            if self.write_pos >= len {
                self.write_pos = 0;
            }

            // Look at both incoming peak and delayed peak
            let peak = input.abs().max(delayed.abs());
            let desired_gain = if peak > ceil { ceil / peak } else { 1.0 };

            if desired_gain < self.gain {
                // Instant attack to prevent overs
                self.gain = desired_gain;
            } else {
                self.gain = self.release_coeff * self.gain + (1.0 - self.release_coeff) * desired_gain;
            }

            *s = (delayed * self.gain).clamp(-ceil, ceil);
        }
    }
}
