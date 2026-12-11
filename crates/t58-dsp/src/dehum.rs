use crate::biquad::Biquad;

const MAX_NOTCHES: usize = 12;

/// Bank of high-Q harmonic notch filters for surgical AC mains hum removal
/// (e.g., 50/100/150/200/250/300/400 Hz) plus optional calibrated tonal peaks.
#[derive(Debug, Clone)]
pub struct DeHumBank {
    notches: Vec<Biquad>,
    active_count: usize,
}

impl DeHumBank {
    pub fn new(sr: f64, mains_hz: f32, harmonics: usize, q: f32, extra_freqs: &[f32]) -> Self {
        let mut bank = Self {
            notches: vec![Biquad::bypass(); MAX_NOTCHES],
            active_count: 0,
        };
        bank.configure(sr, mains_hz, harmonics, q, extra_freqs);
        bank
    }

    pub fn configure(
        &mut self,
        sr: f64,
        mains_hz: f32,
        harmonics: usize,
        q: f32,
        extra_freqs: &[f32],
    ) {
        let mut idx = 0;
        let base = mains_hz.clamp(45.0, 65.0) as f64;
        let max_h = harmonics.min(8);

        for h in 1..=max_h {
            if idx >= MAX_NOTCHES {
                break;
            }
            let freq = base * (h as f64);
            // Slightly tighter Q on higher harmonics to keep speech transparent
            let harmonic_q = (q as f64) * (1.0 + 0.15 * (h.saturating_sub(1) as f64));
            self.notches[idx].set_notch(sr, freq, harmonic_q);
            idx += 1;
        }

        for &ef in extra_freqs {
            if idx >= MAX_NOTCHES {
                break;
            }
            if ef >= 40.0 && ef <= (sr as f32) * 0.45 {
                // Skip if already within 4 Hz of an existing harmonic notch
                let dup = (1..=max_h).any(|h| ((base * h as f64) - ef as f64).abs() < 4.0);
                if !dup {
                    self.notches[idx].set_notch(sr, ef as f64, (q as f64).max(20.0));
                    idx += 1;
                }
            }
        }

        self.active_count = idx;
    }

    pub fn reset(&mut self) {
        for n in &mut self.notches[..self.active_count] {
            n.reset();
        }
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32]) {
        for n in &mut self.notches[..self.active_count] {
            n.process_block(buf);
        }
    }
}
