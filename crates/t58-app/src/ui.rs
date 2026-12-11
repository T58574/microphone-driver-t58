use crate::audio::{AudioDeviceInfo, EngineStatus};
use crate::config::AppConfig;
use crate::ipc::{IpcClient, IpcRequest, IpcResponse};
use anyhow::Result;
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use std::time::{Duration, Instant};
use t58_dsp::calibrator::CalibrationResult;
use t58_dsp::config::{DenoiserMode, DspConfig, PresetId};
use t58_dsp::meters::MeterSnapshot;

const BG_CHASSIS: Color32 = Color32::from_rgb(17, 19, 22);
const BG_PANEL: Color32 = Color32::from_rgb(24, 27, 32);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(38, 44, 52);
const AMBER: Color32 = Color32::from_rgb(232, 168, 56);
const EMERALD: Color32 = Color32::from_rgb(46, 196, 134);
const CORAL: Color32 = Color32::from_rgb(229, 83, 83);
const TEXT_MAIN: Color32 = Color32::from_rgb(233, 236, 239);
const TEXT_MUTED: Color32 = Color32::from_rgb(139, 149, 165);

pub const UI_WINDOW_TITLE: &str = "T58 Mic DSP — Studio Control Panel";

/// If the Control Panel window is already open, bring it to foreground and return true.
#[cfg(windows)]
pub fn focus_existing_ui_window() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    let title: Vec<u16> = format!("{UI_WINDOW_TITLE}\0").encode_utf16().collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
            return true;
        }
    }
    false
}

#[cfg(not(windows))]
pub fn focus_existing_ui_window() -> bool {
    false
}

#[cfg(windows)]
struct UiSingleInstanceGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for UiSingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn acquire_ui_mutex() -> Option<UiSingleInstanceGuard> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const std::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> HANDLE;
    }
    let name: Vec<u16> = "Local\\T58MicDSP_UI_SingleInstance\0".encode_utf16().collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if handle.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return None;
        }
        Some(UiSingleInstanceGuard(handle))
    }
}

pub fn run_control_panel() -> Result<()> {
    // Enforce strict single-instance UI window: focus existing window if already open
    #[cfg(windows)]
    let _guard = match acquire_ui_mutex() {
        Some(g) => g,
        None => {
            focus_existing_ui_window();
            return Ok(());
        }
    };

    if focus_existing_ui_window() {
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(UI_WINDOW_TITLE)
            .with_inner_size([790.0, 595.0])
            .with_min_inner_size([720.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        "T58 Mic DSP",
        options,
        Box::new(|cc| {
            apply_studio_theme(&cc.egui_ctx);
            Ok(Box::new(ControlPanelApp::new()))
        }),
    )
    .map_err(|e| anyhow::anyhow!("UI error: {e}"))
}

fn apply_studio_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CHASSIS;
    visuals.panel_fill = BG_CHASSIS;
    visuals.faint_bg_color = BG_PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(12, 14, 17);
    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_MAIN);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(31, 35, 42);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(42, 48, 58);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, AMBER);
    visuals.widgets.active.bg_fill = AMBER;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::BLACK);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(232, 168, 56, 65);
    visuals.selection.stroke = Stroke::new(1.0_f32, AMBER);
    ctx.set_visuals(visuals);
}

struct ControlPanelApp {
    client: Option<IpcClient>,
    config: AppConfig,
    status: EngineStatus,
    meters: MeterSnapshot,
    capture_devices: Vec<AudioDeviceInfo>,
    render_devices: Vec<AudioDeviceInfo>,
    last_calibration: Option<CalibrationResult>,
    connected: bool,
    error_banner: Option<String>,
    last_poll: Instant,
    dirty_config: bool,
    last_push: Instant,
}

impl ControlPanelApp {
    fn new() -> Self {
        let mut app = Self {
            client: None,
            config: AppConfig::default(),
            status: EngineStatus::default(),
            meters: MeterSnapshot::default(),
            capture_devices: Vec::new(),
            render_devices: Vec::new(),
            last_calibration: None,
            connected: false,
            error_banner: None,
            last_poll: Instant::now() - Duration::from_secs(1),
            dirty_config: false,
            last_push: Instant::now(),
        };
        app.reconnect_and_sync();
        app
    }

    fn reconnect_and_sync(&mut self) {
        match IpcClient::connect() {
            Ok(mut c) => match c.request(&IpcRequest::GetState) {
                Ok(IpcResponse::State {
                    config,
                    status,
                    meters,
                    capture_devices,
                    render_devices,
                    last_calibration,
                }) => {
                    self.config = config;
                    self.status = status;
                    self.meters = meters;
                    self.capture_devices = capture_devices;
                    self.render_devices = render_devices;
                    self.last_calibration = last_calibration;
                    self.client = Some(c);
                    self.connected = true;
                    self.error_banner = None;
                }
                Ok(IpcResponse::Error { message }) => {
                    self.error_banner = Some(message);
                    self.connected = false;
                }
                _ => {
                    self.connected = false;
                }
            },
            Err(e) => {
                self.connected = false;
                self.error_banner = Some(format!("Daemon offline ({e}). Start t58-mic.exe first."));
            }
        }
    }

    fn push_config(&mut self) {
        if let Some(c) = self.client.as_mut() {
            match c.request(&IpcRequest::UpdateConfig {
                config: self.config.clone(),
            }) {
                Ok(IpcResponse::Ok) => {
                    self.dirty_config = false;
                    self.last_push = Instant::now();
                }
                Ok(IpcResponse::Error { message }) => {
                    self.error_banner = Some(message);
                }
                Err(_) => {
                    self.connected = false;
                    self.client = None;
                }
                _ => {}
            }
        }
    }

    fn poll_meters(&mut self) {
        if !self.connected {
            return;
        }
        if let Some(c) = self.client.as_mut() {
            match c.request(&IpcRequest::GetMeters) {
                Ok(IpcResponse::Meters {
                    meters,
                    status,
                    last_calibration,
                }) => {
                    self.meters = meters;
                    self.status = status;
                    if last_calibration.is_some() && self.last_calibration.is_none() {
                        // Refresh full config after auto-calibration completes
                        self.last_calibration = last_calibration;
                        self.reconnect_and_sync();
                    } else {
                        self.last_calibration = last_calibration;
                    }
                }
                Err(_) => {
                    self.connected = false;
                    self.client = None;
                }
                _ => {}
            }
        }
    }
}

impl eframe::App for ControlPanelApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 30 Hz live meter refresh while control panel window is open
        ctx.request_repaint_after(Duration::from_millis(33));

        if self.last_poll.elapsed() >= Duration::from_millis(33) {
            self.last_poll = Instant::now();
            if self.connected {
                self.poll_meters();
            }
        }

        if self.dirty_config && self.last_push.elapsed() >= Duration::from_millis(45) {
            self.push_config();
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_CHASSIS).inner_margin(Margin::same(14)))
            .show(ctx, |ui| {
                // === TOP TRANSPORT & PRESET BAR ===
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("T58 MIC DSP")
                            .size(18.0)
                            .strong()
                            .color(TEXT_MAIN),
                    );
                    ui.add_space(6.0);

                    let active = self.config.dsp.enabled;
                    let btn_text = if active { "ACTIVE" } else { "BYPASSED" };
                    let btn_fill = if active { AMBER } else { Color32::from_rgb(55, 60, 68) };
                    let txt_col = if active { Color32::BLACK } else { TEXT_MAIN };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(btn_text).strong().color(txt_col))
                                .fill(btn_fill)
                                .corner_radius(CornerRadius::same(4))
                                .min_size(Vec2::new(92.0, 26.0)),
                        )
                        .clicked()
                    {
                        self.config.dsp.enabled = !self.config.dsp.enabled;
                        self.push_config();
                    }

                    ui.add_space(10.0);

                    for preset in [
                        PresetId::StudioWarm,
                        PresetId::CleanVoice,
                        PresetId::BroadcastRadio,
                        PresetId::UltraLight,
                    ] {
                        let sel = self.config.dsp.preset == preset;
                        let label = match preset {
                            PresetId::StudioWarm => "Studio Warm",
                            PresetId::CleanVoice => "Clean",
                            PresetId::BroadcastRadio => "Radio",
                            PresetId::UltraLight => "Ultra Light",
                            PresetId::Custom => "Custom",
                        };
                        if ui
                            .selectable_label(
                                sel,
                                RichText::new(label)
                                    .size(12.5)
                                    .color(if sel { AMBER } else { TEXT_MUTED }),
                            )
                            .clicked()
                        {
                            let keep_notches = self.config.dsp.extra_notch_freqs_hz.clone();
                            let keep_mains = self.config.dsp.mains_freq_hz;
                            self.config.dsp = DspConfig::from_preset(preset);
                            self.config.dsp.extra_notch_freqs_hz = keep_notches;
                            self.config.dsp.mains_freq_hz = keep_mains;
                            self.push_config();
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let core_badge = if self.status.pinned_e_cores {
                            format!(
                                "E-CORE ({}) | {:.1} ms",
                                self.status.e_core_count,
                                self.meters.dsp_time_us / 1000.0
                            )
                        } else {
                            format!("CPU | {:.1} ms", self.meters.dsp_time_us / 1000.0)
                        };
                        ui.label(
                            RichText::new(core_badge)
                                .size(11.5)
                                .monospace()
                                .color(if self.status.pinned_e_cores {
                                    EMERALD
                                } else {
                                    TEXT_MUTED
                                }),
                        );
                    });
                });

                if let Some(err) = self.error_banner.clone() {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&err).color(CORAL).size(12.0));
                        if ui.button("Reconnect").clicked() {
                            self.reconnect_and_sync();
                        }
                    });
                }

                ui.add_space(10.0);

                // === LIVE STUDIO METER BRIDGE ===
                panel_card(ui, |ui| {
                    ui.columns(3, |cols| {
                        draw_db_meter(&mut cols[0], "RAW INPUT", self.meters.in_rms_db, self.meters.in_peak_db, TEXT_MUTED);
                        draw_db_meter(&mut cols[1], "ENHANCED OUTPUT", self.meters.out_rms_db, self.meters.out_peak_db, EMERALD);

                        cols[2].vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("COMP GR").size(11.0).color(TEXT_MUTED));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "-{:.1} dB  |  SNR {:+.0} dB",
                                            self.meters.gain_reduction_db, self.meters.lsnr_db
                                        ))
                                        .size(11.0)
                                        .monospace()
                                        .color(AMBER),
                                    );
                                });
                            });
                            let gr_frac = (self.meters.gain_reduction_db / 18.0).clamp(0.0, 1.0);
                            draw_bar(ui, gr_frac, CORAL);
                        });
                    });

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if self.meters.calibrating {
                            ui.label(
                                RichText::new(format!(
                                    "Stay quiet... Calibrating {:.0}%",
                                    self.meters.calibration_progress * 100.0
                                ))
                                .color(AMBER)
                                .strong(),
                            );
                        } else if ui.button("Auto-Calibrate Silence (2.5s)").clicked() {
                            if let Some(c) = self.client.as_mut() {
                                let _ = c.request(&IpcRequest::StartCalibration);
                            }
                        }

                        ui.add_space(12.0);
                        if ui
                            .checkbox(
                                &mut self.config.monitor_enabled,
                                "Listen (off while recording)",
                            )
                            .changed()
                        {
                            self.push_config();
                        }

                        ui.add_space(12.0);
                        if ui
                            .checkbox(&mut self.config.autostart, "Start with Windows")
                            .changed()
                        {
                            self.push_config();
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(ref cal) = self.last_calibration {
                                ui.label(
                                    RichText::new(format!(
                                        "Calibrated: floor {:.1} dB, {:.0} Hz mains",
                                        cal.noise_floor_db, cal.detected_mains_hz
                                    ))
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                                );
                            }
                        });
                    });
                });

                ui.add_space(10.0);

                // === 2-COLUMN CHANNEL STRIP ===
                let mut changed = false;
                let mut routing_changed = false;

                ui.columns(2, |cols| {
                    // LEFT COLUMN: Routing + Noise/Hum Reduction
                    cols[0].vertical(|ui| {
                        panel_card(ui, |ui| {
                            section_title(ui, "ROUTING");
                            let cur_in = self
                                .capture_devices
                                .iter()
                                .find(|d| Some(&d.id) == self.config.input_device_id.as_ref())
                                .map(|d| d.name.as_str())
                                .unwrap_or(if self.status.input_name.is_empty() {
                                    "Auto (Physical Mic)"
                                } else {
                                    &self.status.input_name
                                })
                                .to_string();

                            egui::ComboBox::from_label("Input Mic")
                                .width(230.0)
                                .selected_text(truncate(&cur_in, 30))
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(&mut self.config.input_device_id, None, "Auto (Physical Mic)")
                                        .changed()
                                    {
                                        routing_changed = true;
                                    }
                                    for d in &self.capture_devices {
                                        if d.is_virtual_cable {
                                            continue;
                                        }
                                        if ui
                                            .selectable_value(
                                                &mut self.config.input_device_id,
                                                Some(d.id.clone()),
                                                &d.name,
                                            )
                                            .changed()
                                        {
                                            routing_changed = true;
                                        }
                                    }
                                });

                            ui.add_space(4.0);
                            let cur_out = self
                                .render_devices
                                .iter()
                                .find(|d| Some(&d.id) == self.config.output_device_id.as_ref())
                                .map(|d| d.name.as_str())
                                .unwrap_or(if self.status.output_name.is_empty() {
                                    "Auto (VB-Cable Input)"
                                } else {
                                    &self.status.output_name
                                })
                                .to_string();

                            egui::ComboBox::from_label("Virtual Out")
                                .width(230.0)
                                .selected_text(truncate(&cur_out, 30))
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_value(&mut self.config.output_device_id, None, "Auto (VB-Cable)")
                                        .changed()
                                    {
                                        routing_changed = true;
                                    }
                                    for d in &self.render_devices {
                                        if ui
                                            .selectable_value(
                                                &mut self.config.output_device_id,
                                                Some(d.id.clone()),
                                                &d.name,
                                            )
                                            .changed()
                                        {
                                            routing_changed = true;
                                        }
                                    }
                                });

                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Select 'CABLE Output (VB-Audio Virtual Cable)' in Discord / OBS.")
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                        });

                        ui.add_space(10.0);

                        panel_card(ui, |ui| {
                            section_title(ui, "NOISE, HUM & REVERB");

                            ui.horizontal(|ui| {
                                ui.label("AI Engine:");
                                changed |= ui
                                    .selectable_value(
                                        &mut self.config.dsp.denoiser_mode,
                                        DenoiserMode::DeepFilter,
                                        "DeepFilterNet3",
                                    )
                                    .changed();
                                changed |= ui
                                    .selectable_value(
                                        &mut self.config.dsp.denoiser_mode,
                                        DenoiserMode::Rnnoise,
                                        "RNNoise",
                                    )
                                    .changed();
                                changed |= ui
                                    .selectable_value(
                                        &mut self.config.dsp.denoiser_mode,
                                        DenoiserMode::Off,
                                        "Off",
                                    )
                                    .changed();
                            });

                            if self.config.dsp.denoiser_mode == DenoiserMode::DeepFilter {
                                changed |= ui
                                    .add(
                                        egui::Slider::new(&mut self.config.dsp.df_atten_lim_db, 12.0..=100.0)
                                            .text("Max Denoise (dB)"),
                                    )
                                    .changed();
                                changed |= ui
                                    .add(
                                        egui::Slider::new(&mut self.config.dsp.df_post_filter_beta, 0.0..=0.05)
                                            .text("Dereverb Polish"),
                                    )
                                    .changed();
                            }

                            ui.separator();
                            ui.horizontal(|ui| {
                                changed |= ui.checkbox(&mut self.config.dsp.hpf_enabled, "HPF").changed();
                                changed |= ui
                                    .add(
                                        egui::Slider::new(&mut self.config.dsp.hpf_freq_hz, 50.0..=130.0)
                                            .suffix(" Hz"),
                                    )
                                    .changed();
                            });

                            ui.horizontal(|ui| {
                                changed |= ui.checkbox(&mut self.config.dsp.dehum_enabled, "De-Hum").changed();
                                changed |= ui
                                    .selectable_value(&mut self.config.dsp.mains_freq_hz, 50.0, "50 Hz")
                                    .changed();
                                changed |= ui
                                    .selectable_value(&mut self.config.dsp.mains_freq_hz, 60.0, "60 Hz")
                                    .changed();
                            });

                            ui.horizontal(|ui| {
                                changed |= ui
                                    .checkbox(&mut self.config.dsp.expander_enabled, "Gate")
                                    .changed();
                                changed |= ui
                                    .add(
                                        egui::Slider::new(&mut self.config.dsp.expander_threshold_db, -65.0..=-25.0)
                                            .suffix(" dB"),
                                    )
                                    .changed();
                            });
                        });
                    });

                    // RIGHT COLUMN: Voice Sculpting EQ + Broadcast Dynamics
                    cols[1].vertical(|ui| {
                        panel_card(ui, |ui| {
                            ui.horizontal(|ui| {
                                section_title(ui, "VOICE SCULPTING EQ");
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    changed |= ui.checkbox(&mut self.config.dsp.eq_enabled, "On").changed();
                                });
                            });
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.eq_warmth_db, -6.0..=8.0)
                                        .text("Warmth (140 Hz)")
                                        .suffix(" dB"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.eq_debox_db, -10.0..=4.0)
                                        .text("De-Box (400 Hz)")
                                        .suffix(" dB"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.eq_presence_db, -6.0..=8.0)
                                        .text("Presence (3.2 kHz)")
                                        .suffix(" dB"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.eq_air_db, -6.0..=8.0)
                                        .text("Air Shelf (8.5 kHz)")
                                        .suffix(" dB"),
                                )
                                .changed();
                        });

                        ui.add_space(10.0);

                        panel_card(ui, |ui| {
                            ui.horizontal(|ui| {
                                section_title(ui, "BROADCAST DYNAMICS");
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    changed |= ui
                                        .checkbox(&mut self.config.dsp.compressor_enabled, "Comp")
                                        .changed();
                                    changed |= ui
                                        .checkbox(&mut self.config.dsp.deesser_enabled, "De-Ess")
                                        .changed();
                                });
                            });
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.pre_gain_db, 0.0..=24.0)
                                        .text("Mic Pre-Gain")
                                        .suffix(" dB"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.comp_threshold_db, -36.0..=-8.0)
                                        .text("Comp Thresh")
                                        .suffix(" dB"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.comp_ratio, 1.5..=6.0)
                                        .text("Comp Ratio")
                                        .suffix(":1"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.comp_makeup_db, 0.0..=16.0)
                                        .text("Makeup Gain")
                                        .suffix(" dB"),
                                )
                                .changed();
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.config.dsp.output_gain_db, -12.0..=12.0)
                                        .text("Output Trim")
                                        .suffix(" dB"),
                                )
                                .changed();
                        });
                    });
                });

                if changed {
                    self.config.dsp.preset = PresetId::Custom;
                    self.dirty_config = true;
                }
                if routing_changed {
                    self.push_config();
                    if let Some(c) = self.client.as_mut() {
                        let _ = c.request(&IpcRequest::RestartAudio);
                    }
                    self.reconnect_and_sync();
                }
            });
    }
}

fn panel_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, add_contents);
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(11.5)
            .strong()
            .color(AMBER),
    );
    ui.add_space(4.0);
}

fn draw_db_meter(ui: &mut egui::Ui, label: &str, rms_db: f32, peak_db: f32, color: Color32) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).size(11.0).color(TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{:.1} dB", rms_db.max(-90.0)))
                        .size(11.0)
                        .monospace()
                        .color(TEXT_MAIN),
                );
            });
        });
        let rms_frac = ((rms_db + 66.0) / 66.0).clamp(0.0, 1.0);
        let peak_frac = ((peak_db + 66.0) / 66.0).clamp(0.0, 1.0);
        let bar_color = if peak_db > -2.0 {
            CORAL
        } else if peak_db > -9.0 {
            AMBER
        } else {
            color
        };
        let rect = draw_bar(ui, rms_frac, bar_color);
        let peak_x = rect.left() + rect.width() * peak_frac;
        ui.painter().line_segment(
            [
                egui::pos2(peak_x, rect.top()),
                egui::pos2(peak_x, rect.bottom()),
            ],
            Stroke::new(2.0_f32, TEXT_MAIN),
        );
    });
}

fn draw_bar(ui: &mut egui::Ui, frac: f32, color: Color32) -> egui::Rect {
    let desired = Vec2::new(ui.available_width(), 12.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(12, 14, 17));
    if frac > 0.002 {
        let filled = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.left() + rect.width() * frac, rect.bottom()),
        );
        p.rect_filled(filled, CornerRadius::same(3), color);
    }
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    rect
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
