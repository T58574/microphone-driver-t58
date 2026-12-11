use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MeterSnapshot {
    pub in_rms_db: f32,
    pub in_peak_db: f32,
    pub out_rms_db: f32,
    pub out_peak_db: f32,
    pub gain_reduction_db: f32,
    pub lsnr_db: f32,
    pub dsp_time_us: f32,
    pub cpu_budget_pct: f32,
    pub underruns: u64,
    pub overruns: u64,
    pub calibrating: bool,
    pub calibration_progress: f32,
}

/// Lock-free atomic metering shared between the real-time DSP thread and UI/IPC.
pub struct AtomicMeters {
    in_rms_db: AtomicU32,
    in_peak_db: AtomicU32,
    out_rms_db: AtomicU32,
    out_peak_db: AtomicU32,
    gain_reduction_db: AtomicU32,
    lsnr_db: AtomicU32,
    dsp_time_us: AtomicU32,
    cal_progress: AtomicU32,
    underruns: AtomicU64,
    overruns: AtomicU64,
}

impl Default for AtomicMeters {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicMeters {
    pub fn new() -> Self {
        Self {
            in_rms_db: AtomicU32::new((-96.0_f32).to_bits()),
            in_peak_db: AtomicU32::new((-96.0_f32).to_bits()),
            out_rms_db: AtomicU32::new((-96.0_f32).to_bits()),
            out_peak_db: AtomicU32::new((-96.0_f32).to_bits()),
            gain_reduction_db: AtomicU32::new(0.0_f32.to_bits()),
            lsnr_db: AtomicU32::new(0.0_f32.to_bits()),
            dsp_time_us: AtomicU32::new(0.0_f32.to_bits()),
            cal_progress: AtomicU32::new((-1.0_f32).to_bits()),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
        }
    }

    #[inline]
    fn store_f32(a: &AtomicU32, v: f32) {
        a.store(v.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn load_f32(a: &AtomicU32) -> f32 {
        f32::from_bits(a.load(Ordering::Relaxed))
    }

    pub fn update_frame(
        &self,
        in_rms_db: f32,
        in_peak_db: f32,
        out_rms_db: f32,
        out_peak_db: f32,
        gr_db: f32,
        lsnr_db: f32,
        dsp_time_us: f32,
    ) {
        // Exponential smoothing for readable UI meters
        let smooth = |old: f32, new: f32| -> f32 {
            if new > old {
                old * 0.3 + new * 0.7
            } else {
                old * 0.82 + new * 0.18
            }
        };
        Self::store_f32(&self.in_rms_db, smooth(Self::load_f32(&self.in_rms_db), in_rms_db));
        Self::store_f32(&self.in_peak_db, smooth(Self::load_f32(&self.in_peak_db), in_peak_db));
        Self::store_f32(&self.out_rms_db, smooth(Self::load_f32(&self.out_rms_db), out_rms_db));
        Self::store_f32(&self.out_peak_db, smooth(Self::load_f32(&self.out_peak_db), out_peak_db));
        Self::store_f32(&self.gain_reduction_db, smooth(Self::load_f32(&self.gain_reduction_db), gr_db));
        Self::store_f32(&self.lsnr_db, smooth(Self::load_f32(&self.lsnr_db), lsnr_db));
        Self::store_f32(&self.dsp_time_us, Self::load_f32(&self.dsp_time_us) * 0.85 + dsp_time_us * 0.15);
    }

    pub fn set_calibration_progress(&self, progress: Option<f32>) {
        Self::store_f32(&self.cal_progress, progress.unwrap_or(-1.0));
    }

    pub fn inc_underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_overrun(&self) {
        self.overruns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MeterSnapshot {
        let dsp_us = Self::load_f32(&self.dsp_time_us);
        let cal = Self::load_f32(&self.cal_progress);
        MeterSnapshot {
            in_rms_db: Self::load_f32(&self.in_rms_db),
            in_peak_db: Self::load_f32(&self.in_peak_db),
            out_rms_db: Self::load_f32(&self.out_rms_db),
            out_peak_db: Self::load_f32(&self.out_peak_db),
            gain_reduction_db: Self::load_f32(&self.gain_reduction_db),
            lsnr_db: Self::load_f32(&self.lsnr_db),
            dsp_time_us: dsp_us,
            // Percentage of 10,000 us (10 ms) frame budget on a single E-core
            cpu_budget_pct: (dsp_us / 10_000.0) * 100.0,
            underruns: self.underruns.load(Ordering::Relaxed),
            overruns: self.overruns.load(Ordering::Relaxed),
            calibrating: cal >= 0.0,
            calibration_progress: cal.max(0.0),
        }
    }
}
