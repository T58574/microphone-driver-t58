use std::f64::consts::PI;

/// Direct Form II Transposed Biquad filter with f64 internal state
/// for rock-solid precision at low frequencies (50-100 Hz) and zero denormals.
#[derive(Debug, Clone)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Default for Biquad {
    fn default() -> Self {
        Self::bypass()
    }
}

impl Biquad {
    pub fn bypass() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub fn set_highpass(&mut self, sr: f64, freq_hz: f64, q: f64) {
        let f = freq_hz.clamp(10.0, sr * 0.45);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5) / a0;
        self.b1 = -(1.0 + cos_w0) / a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    pub fn set_lowpass(&mut self, sr: f64, freq_hz: f64, q: f64) {
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 - cos_w0) * 0.5) / a0;
        self.b1 = (1.0 - cos_w0) / a0;
        self.b2 = ((1.0 - cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    pub fn set_notch(&mut self, sr: f64, freq_hz: f64, q: f64) {
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.5));
        let a0 = 1.0 + alpha;
        self.b0 = 1.0 / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = 1.0 / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    pub fn set_peaking(&mut self, sr: f64, freq_hz: f64, q: f64, gain_db: f64) {
        if gain_db.abs() < 0.01 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    pub fn set_high_shelf(&mut self, sr: f64, freq_hz: f64, slope: f64, gain_db: f64) {
        if gain_db.abs() < 0.01 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = (sin_w0 / 2.0) * ((a + 1.0 / a) * (1.0 / slope.max(0.1) - 1.0) + 2.0).max(0.0).sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    pub fn set_bandpass(&mut self, sr: f64, freq_hz: f64, q: f64) {
        let f = freq_hz.clamp(20.0, sr * 0.45);
        let w0 = 2.0 * PI * f / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline(always)]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let xd = x as f64;
        let y = self.b0 * xd + self.z1;
        let mut z1 = self.b1 * xd - self.a1 * y + self.z2;
        let mut z2 = self.b2 * xd - self.a2 * y;
        // Flush subnormals
        if z1.abs() < 1e-24 {
            z1 = 0.0;
        }
        if z2.abs() < 1e-24 {
            z2 = 0.0;
        }
        self.z1 = z1;
        self.z2 = z2;
        y as f32
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            *s = self.process_sample(*s);
        }
    }
}

/// 4th-order Butterworth High-Pass Filter (24 dB/oct rolloff) for removing
/// 50 Hz mains rumble, desk bumps, and fan sub-bass cleanly.
#[derive(Debug, Clone)]
pub struct ButterworthHpf4 {
    s1: Biquad,
    s2: Biquad,
}

impl ButterworthHpf4 {
    pub fn new(sr: f64, freq_hz: f64) -> Self {
        let mut h = Self {
            s1: Biquad::bypass(),
            s2: Biquad::bypass(),
        };
        h.configure(sr, freq_hz);
        h
    }

    pub fn configure(&mut self, sr: f64, freq_hz: f64) {
        // Exact 4th-order Butterworth pole Q factors
        self.s1.set_highpass(sr, freq_hz, 0.541196100146197);
        self.s2.set_highpass(sr, freq_hz, 1.3065629648763766);
    }

    pub fn reset(&mut self) {
        self.s1.reset();
        self.s2.reset();
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        self.s1.process_block(buf);
        self.s2.process_block(buf);
    }
}

/// 5-band studio voice sculpting EQ calibrated for budget electret capsules:
/// - Band 1: Chest warmth (peaking ~135 Hz)
/// - Band 2: De-box / hollow room mud cut (peaking ~420 Hz)
/// - Band 3: Anti-nasal / tin-can cut (peaking ~880 Hz, tracks de-box)
/// - Band 4: Vocal presence / intelligibility (peaking ~2900 Hz)
/// - Band 5: Air / crispness (high shelf ~7500 Hz)
#[derive(Debug, Clone)]
pub struct VoiceEq {
    warmth: Biquad,
    debox: Biquad,
    denasal: Biquad,
    presence: Biquad,
    air: Biquad,
}

impl VoiceEq {
    pub fn new(sr: f64, warmth_db: f32, debox_db: f32, presence_db: f32, air_db: f32) -> Self {
        let mut eq = Self {
            warmth: Biquad::bypass(),
            debox: Biquad::bypass(),
            denasal: Biquad::bypass(),
            presence: Biquad::bypass(),
            air: Biquad::bypass(),
        };
        eq.configure(sr, warmth_db, debox_db, presence_db, air_db);
        eq
    }

    pub fn configure(&mut self, sr: f64, warmth_db: f32, debox_db: f32, presence_db: f32, air_db: f32) {
        self.warmth.set_peaking(sr, 135.0, 0.95, warmth_db as f64);
        self.debox.set_peaking(sr, 420.0, 1.05, debox_db as f64);
        // Subtle secondary nasal cut (45% of de-box cut) eliminates "plastic cup" honk
        let nasal_cut = if debox_db < 0.0 { debox_db * 0.45 } else { 0.0 };
        self.denasal.set_peaking(sr, 880.0, 1.35, nasal_cut as f64);
        self.presence.set_peaking(sr, 2900.0, 0.82, presence_db as f64);
        self.air.set_high_shelf(sr, 7500.0, 0.65, air_db as f64);
    }

    pub fn reset(&mut self) {
        self.warmth.reset();
        self.debox.reset();
        self.denasal.reset();
        self.presence.reset();
        self.air.reset();
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        self.warmth.process_block(buf);
        self.debox.process_block(buf);
        self.denasal.process_block(buf);
        self.presence.process_block(buf);
        self.air.process_block(buf);
    }
}
