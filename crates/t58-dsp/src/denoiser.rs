use crate::config::{DenoiserMode, FRAME_SIZE};
use anyhow::Result;
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use nnnoiseless::DenoiseState;

pub struct NeuralDenoiser {
    mode: DenoiserMode,
    df: Option<DfTract>,
    rnnoise: Option<Box<DenoiseState<'static>>>,
    rn_in: [f32; FRAME_SIZE],
    rn_out: [f32; FRAME_SIZE],
    df_out: [f32; FRAME_SIZE],
    atten_lim_db: f32,
    post_filter_beta: f32,
}

impl NeuralDenoiser {
    pub fn new(mode: DenoiserMode, atten_lim_db: f32, post_filter_beta: f32) -> Result<Self> {
        let mut this = Self {
            mode,
            df: None,
            rnnoise: None,
            rn_in: [0.0; FRAME_SIZE],
            rn_out: [0.0; FRAME_SIZE],
            df_out: [0.0; FRAME_SIZE],
            atten_lim_db,
            post_filter_beta,
        };
        this.ensure_engine(mode)?;
        Ok(this)
    }

    fn ensure_engine(&mut self, mode: DenoiserMode) -> Result<()> {
        self.mode = mode;
        match mode {
            DenoiserMode::DeepFilter => {
                if self.df.is_none() {
                    let mut rp = RuntimeParams::default_with_ch(1)
                        .with_atten_lim(self.atten_lim_db);
                    if self.post_filter_beta > 0.0 {
                        rp = rp.with_post_filter(self.post_filter_beta);
                    }
                    let df = DfTract::new(DfParams::default(), &rp)?;
                    self.df = Some(df);
                }
            }
            DenoiserMode::Rnnoise => {
                if self.rnnoise.is_none() {
                    self.rnnoise = Some(DenoiseState::new());
                }
            }
            DenoiserMode::Off => {}
        }
        Ok(())
    }

    pub fn set_mode(&mut self, mode: DenoiserMode) -> Result<()> {
        if self.mode != mode {
            self.ensure_engine(mode)?;
        }
        Ok(())
    }

    pub fn set_df_params(&mut self, atten_lim_db: f32, post_filter_beta: f32) {
        self.atten_lim_db = atten_lim_db.clamp(0.0, 100.0);
        self.post_filter_beta = post_filter_beta.clamp(0.0, 0.05);
        if let Some(df) = self.df.as_mut() {
            df.set_atten_lim(self.atten_lim_db);
            df.set_pf_beta(self.post_filter_beta);
        }
    }

    pub fn reset(&mut self) {
        if let Some(df) = self.df.as_mut() {
            let _ = df.init();
        }
        if self.rnnoise.is_some() {
            self.rnnoise = Some(DenoiseState::new());
        }
    }

    /// Process exactly `FRAME_SIZE` (480) samples at 48 kHz in-place.
    /// Returns estimated local SNR in dB (or VAD probability mapped to dB for RNNoise).
    pub fn process_frame(&mut self, frame: &mut [f32; FRAME_SIZE]) -> f32 {
        match self.mode {
            DenoiserMode::DeepFilter => {
                if let Some(df) = self.df.as_mut() {
                    if let (Ok(noisy), Ok(enh)) = (
                        ArrayView2::from_shape((1, FRAME_SIZE), &frame[..]),
                        ArrayViewMut2::from_shape((1, FRAME_SIZE), &mut self.df_out[..]),
                    ) {
                        match df.process(noisy, enh) {
                            Ok(lsnr) => {
                                frame.copy_from_slice(&self.df_out);
                                return lsnr;
                            }
                            Err(_) => return 0.0,
                        }
                    }
                }
                0.0
            }
            DenoiserMode::Rnnoise => {
                if let Some(rn) = self.rnnoise.as_mut() {
                    // nnnoiseless operates on 16-bit PCM float range [-32768.0, 32768.0]
                    for i in 0..FRAME_SIZE {
                        self.rn_in[i] = frame[i] * 32768.0;
                    }
                    let vad = rn.process_frame(&mut self.rn_out, &self.rn_in);
                    for i in 0..FRAME_SIZE {
                        frame[i] = (self.rn_out[i] * (1.0 / 32768.0)).clamp(-1.0, 1.0);
                    }
                    // Map VAD [0..1] into approximate SNR dB display range [-15..+30]
                    -15.0 + vad * 45.0
                } else {
                    0.0
                }
            }
            DenoiserMode::Off => 0.0,
        }
    }
}
