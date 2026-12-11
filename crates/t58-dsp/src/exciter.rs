use crate::biquad::Biquad;

/// Studio Aural Exciter + Tube Warmth synthesizer.
/// Budget analog 3.5 mm capsules roll off steeply above 2.5 kHz, leaving normal EQ
/// with nothing to boost except preamp hiss. This synthesizes clean, scale-invariant
/// upper harmonics (3.3 - 12 kHz) directly from the intact vocal midrange (1.15 - 3.9 kHz)
/// using full-wave rectification (pure octave-up even harmonics) + soft saturation,
/// plus gentle proximity-effect low-end warmth (85 - 200 Hz).
#[derive(Debug, Clone)]
pub struct HarmonicExciter {
    mid_hpf: Biquad,
    mid_lpf: Biquad,
    air_hpf1: Biquad,
    air_hpf2: Biquad,
    air_lpf: Biquad,
    low_hpf: Biquad,
    low_lpf: Biquad,
    low_out_hpf: Biquad,
    low_out_lpf: Biquad,
    air_amount: f32,
    warmth_amount: f32,
}

impl HarmonicExciter {
    pub fn new(sr: f64, air_amount: f32, warmth_amount: f32) -> Self {
        let mut mid_hpf = Biquad::bypass();
        let mut mid_lpf = Biquad::bypass();
        let mut air_hpf1 = Biquad::bypass();
        let mut air_hpf2 = Biquad::bypass();
        let mut air_lpf = Biquad::bypass();
        let mut low_hpf = Biquad::bypass();
        let mut low_lpf = Biquad::bypass();
        let mut low_out_hpf = Biquad::bypass();
        let mut low_out_lpf = Biquad::bypass();

        // Source band: intact vocal formants (stops before sibilance peak at 5-8 kHz)
        mid_hpf.set_highpass(sr, 1150.0, 0.707);
        mid_lpf.set_lowpass(sr, 3900.0, 0.707);

        // 4th-order Butterworth HPF at 3.3 kHz strips all DC & low intermod artifacts
        air_hpf1.set_highpass(sr, 3300.0, 0.5411961);
        air_hpf2.set_highpass(sr, 3300.0, 1.3065630);
        // Smooth ultrasonic rolloff keeps synthesized air silky rather than brittle
        air_lpf.set_lowpass(sr, 12000.0, 0.707);

        // Proximity warmth band
        low_hpf.set_highpass(sr, 85.0, 0.707);
        low_lpf.set_lowpass(sr, 195.0, 0.707);
        low_out_hpf.set_highpass(sr, 85.0, 0.707);
        low_out_lpf.set_lowpass(sr, 260.0, 0.707);

        Self {
            mid_hpf,
            mid_lpf,
            air_hpf1,
            air_hpf2,
            air_lpf,
            low_hpf,
            low_lpf,
            low_out_hpf,
            low_out_lpf,
            air_amount: air_amount.clamp(0.0, 1.0),
            warmth_amount: warmth_amount.clamp(0.0, 1.0),
        }
    }

    pub fn configure(&mut self, air_amount: f32, warmth_amount: f32) {
        self.air_amount = air_amount.clamp(0.0, 1.0);
        self.warmth_amount = warmth_amount.clamp(0.0, 1.0);
    }

    pub fn reset(&mut self) {
        self.mid_hpf.reset();
        self.mid_lpf.reset();
        self.air_hpf1.reset();
        self.air_hpf2.reset();
        self.air_lpf.reset();
        self.low_hpf.reset();
        self.low_lpf.reset();
        self.low_out_hpf.reset();
        self.low_out_lpf.reset();
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        if self.air_amount < 0.005 && self.warmth_amount < 0.005 {
            return;
        }
        let air_mix = self.air_amount * 0.65;
        let low_mix = self.warmth_amount * 0.35;

        for s in buf.iter_mut() {
            let x = *s;

            // High-frequency harmonic synthesis:
            // Full-wave rectification |mid| generates scale-invariant 2nd & 4th harmonics
            // even on quiet -30 dBFS speech, plus mild soft-clip 3rd harmonic sparkle.
            let mid = self.mid_lpf.process_sample(self.mid_hpf.process_sample(x));
            let even_harm = mid.abs();
            let odd_harm = mid - (mid * 5.0).tanh() * 0.2;
            let raw_hi = even_harm + odd_harm * 0.45;
            let hi_hp = self
                .air_hpf2
                .process_sample(self.air_hpf1.process_sample(raw_hi));
            let harmonics_hi = self.air_lpf.process_sample(hi_hp);

            // Low-end tube proximity warmth (chest body + subtle 2nd harmonic)
            let low = self.low_lpf.process_sample(self.low_hpf.process_sample(x));
            let raw_lo = (low * 3.5).tanh() * (1.0 / 3.5) + low.abs() * 0.22;
            let harmonics_lo = self
                .low_out_lpf
                .process_sample(self.low_out_hpf.process_sample(raw_lo));

            *s = x + harmonics_hi * air_mix + harmonics_lo * low_mix;
        }
    }
}
