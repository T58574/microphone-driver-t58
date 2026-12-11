use serde::{Deserialize, Serialize};

pub const SAMPLE_RATE: usize = 48_000;
pub const FRAME_SIZE: usize = 480; // 10 ms at 48 kHz

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DenoiserMode {
    DeepFilter,
    Rnnoise,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PresetId {
    StudioWarm,
    CleanVoice,
    BroadcastRadio,
    UltraLight,
    Custom,
}

impl PresetId {
    pub fn display_name(self) -> &'static str {
        match self {
            PresetId::StudioWarm => "Studio Warm",
            PresetId::CleanVoice => "Clean Voice",
            PresetId::BroadcastRadio => "Broadcast Radio",
            PresetId::UltraLight => "Ultra Light (RNNoise)",
            PresetId::Custom => "Custom",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DspConfig {
    pub preset: PresetId,
    pub enabled: bool,

    // Stage 1: Input pre-gain (brings quiet analog mic into neural net sweet spot)
    pub pre_gain_db: f32,

    // Stage 2: Subsonic HPF + AC mains harmonic de-hum
    pub hpf_enabled: bool,
    pub hpf_freq_hz: f32,
    pub dehum_enabled: bool,
    pub mains_freq_hz: f32, // 50.0 (EU/RU) or 60.0 (US)
    pub dehum_harmonics: usize,
    pub dehum_q: f32,
    pub extra_notch_freqs_hz: Vec<f32>,

    // Stage 3: Neural noise suppression & dereverb
    pub denoiser_mode: DenoiserMode,
    pub df_atten_lim_db: f32,       // 0..100 dB
    pub df_post_filter_beta: f32,   // 0.0..0.05 (gentle post-filter suppresses residual hiss/reverb)

    // Stage 4: Soft noise expander / gate
    pub expander_enabled: bool,
    pub expander_threshold_db: f32,
    pub expander_ratio: f32,

    // Stage 5: 4-band Voice Sculpting EQ
    pub eq_enabled: bool,
    pub eq_warmth_db: f32,     // ~140 Hz body/warmth
    pub eq_debox_db: f32,      // ~400 Hz room/boxiness cut
    pub eq_presence_db: f32,   // ~3200 Hz speech intelligibility
    pub eq_air_db: f32,        // ~8500 Hz crispness shelf

    // Stage 6: Split-band De-Esser
    pub deesser_enabled: bool,
    pub deesser_threshold_db: f32,
    pub deesser_max_reduction_db: f32,

    // Stage 7: Broadcast Compressor + Lookahead True-Peak Limiter
    pub compressor_enabled: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_makeup_db: f32,
    pub limiter_ceiling_db: f32,

    // Master output trim
    pub output_gain_db: f32,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self::from_preset(PresetId::StudioWarm)
    }
}

impl DspConfig {
    pub fn from_preset(preset: PresetId) -> Self {
        match preset {
            PresetId::StudioWarm => Self {
                preset,
                enabled: true,
                pre_gain_db: 12.0,
                hpf_enabled: true,
                hpf_freq_hz: 82.0,
                dehum_enabled: true,
                mains_freq_hz: 50.0,
                dehum_harmonics: 6,
                dehum_q: 26.0,
                extra_notch_freqs_hz: Vec::new(),
                denoiser_mode: DenoiserMode::DeepFilter,
                df_atten_lim_db: 100.0,
                df_post_filter_beta: 0.02,
                expander_enabled: true,
                expander_threshold_db: -46.0,
                expander_ratio: 3.5,
                eq_enabled: true,
                eq_warmth_db: 2.5,
                eq_debox_db: -4.0,
                eq_presence_db: 4.0,
                eq_air_db: 3.0,
                deesser_enabled: true,
                deesser_threshold_db: -24.0,
                deesser_max_reduction_db: 6.0,
                compressor_enabled: true,
                comp_threshold_db: -22.0,
                comp_ratio: 3.2,
                comp_makeup_db: 7.0,
                limiter_ceiling_db: -1.2,
                output_gain_db: 0.0,
            },
            PresetId::CleanVoice => Self {
                preset,
                enabled: true,
                pre_gain_db: 10.0,
                hpf_enabled: true,
                hpf_freq_hz: 80.0,
                dehum_enabled: true,
                mains_freq_hz: 50.0,
                dehum_harmonics: 5,
                dehum_q: 28.0,
                extra_notch_freqs_hz: Vec::new(),
                denoiser_mode: DenoiserMode::DeepFilter,
                df_atten_lim_db: 100.0,
                df_post_filter_beta: 0.015,
                expander_enabled: true,
                expander_threshold_db: -48.0,
                expander_ratio: 2.8,
                eq_enabled: true,
                eq_warmth_db: 1.0,
                eq_debox_db: -2.5,
                eq_presence_db: 2.5,
                eq_air_db: 1.5,
                deesser_enabled: true,
                deesser_threshold_db: -22.0,
                deesser_max_reduction_db: 5.0,
                compressor_enabled: true,
                comp_threshold_db: -20.0,
                comp_ratio: 2.5,
                comp_makeup_db: 5.0,
                limiter_ceiling_db: -1.2,
                output_gain_db: 0.0,
            },
            PresetId::BroadcastRadio => Self {
                preset,
                enabled: true,
                pre_gain_db: 13.0,
                hpf_enabled: true,
                hpf_freq_hz: 85.0,
                dehum_enabled: true,
                mains_freq_hz: 50.0,
                dehum_harmonics: 6,
                dehum_q: 24.0,
                extra_notch_freqs_hz: Vec::new(),
                denoiser_mode: DenoiserMode::DeepFilter,
                df_atten_lim_db: 100.0,
                df_post_filter_beta: 0.025,
                expander_enabled: true,
                expander_threshold_db: -44.0,
                expander_ratio: 4.5,
                eq_enabled: true,
                eq_warmth_db: 4.0,
                eq_debox_db: -5.0,
                eq_presence_db: 5.0,
                eq_air_db: 3.5,
                deesser_enabled: true,
                deesser_threshold_db: -25.0,
                deesser_max_reduction_db: 7.5,
                compressor_enabled: true,
                comp_threshold_db: -24.0,
                comp_ratio: 4.0,
                comp_makeup_db: 9.0,
                limiter_ceiling_db: -1.0,
                output_gain_db: 0.0,
            },
            PresetId::UltraLight => Self {
                preset,
                enabled: true,
                pre_gain_db: 12.0,
                hpf_enabled: true,
                hpf_freq_hz: 82.0,
                dehum_enabled: true,
                mains_freq_hz: 50.0,
                dehum_harmonics: 6,
                dehum_q: 26.0,
                extra_notch_freqs_hz: Vec::new(),
                denoiser_mode: DenoiserMode::Rnnoise,
                df_atten_lim_db: 100.0,
                df_post_filter_beta: 0.0,
                expander_enabled: true,
                expander_threshold_db: -45.0,
                expander_ratio: 3.5,
                eq_enabled: true,
                eq_warmth_db: 2.5,
                eq_debox_db: -4.0,
                eq_presence_db: 4.0,
                eq_air_db: 2.5,
                deesser_enabled: true,
                deesser_threshold_db: -24.0,
                deesser_max_reduction_db: 6.0,
                compressor_enabled: true,
                comp_threshold_db: -22.0,
                comp_ratio: 3.2,
                comp_makeup_db: 7.0,
                limiter_ceiling_db: -1.2,
                output_gain_db: 0.0,
            },
            PresetId::Custom => Self::from_preset(PresetId::StudioWarm),
        }
    }
}

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10.0_f32.powf(db * 0.05)
}

#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-6).log10()
}
