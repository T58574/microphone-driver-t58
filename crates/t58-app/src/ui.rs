use crate::audio::{AudioDeviceInfo, EngineStatus};
use crate::config::AppConfig;
use crate::ipc::{IpcClient, IpcRequest, IpcResponse};
use anyhow::Result;
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use std::time::{Duration, Instant};
use t58_dsp::calibrator::CalibrationResult;
use t58_dsp::config::{DenoiserMode, DspConfig, PresetId};
use t58_dsp::meters::MeterSnapshot;

const BG_CHASSIS: Color32 = Color32::from_rgb(15, 17, 20);
const BG_PANEL: Color32 = Color32::from_rgb(22, 25, 30);
const BG_WELL: Color32 = Color32::from_rgb(12, 14, 17);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(38, 43, 52);
const AMBER: Color32 = Color32::from_rgb(232, 168, 56);
const EMERALD: Color32 = Color32::from_rgb(46, 196, 134);
const CORAL: Color32 = Color32::from_rgb(229, 83, 83);
const SLATE_BAR: Color32 = Color32::from_rgb(122, 136, 156);
const TEXT_MAIN: Color32 = Color32::from_rgb(234, 237, 241);
const TEXT_MUTED: Color32 = Color32::from_rgb(132, 142, 158);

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
            .with_inner_size([770.0, 514.0])
            .with_min_inner_size([730.0, 496.0]),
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
    visuals.extreme_bg_color = BG_WELL;
    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_MAIN);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 34, 41);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 46, 56);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, AMBER);
    visuals.widgets.active.bg_fill = AMBER;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::BLACK);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(232, 168, 56, 60);
    visuals.selection.stroke = Stroke::new(1.0_f32, AMBER);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.slider_width = 148.0;
    ctx.set_style(style);
}

/// Studio VU ballistics: smooth exponential bar movement + calm peak-hold glide
/// so meters feel silky and hardware-like while IPC polls gently at 10 Hz.
struct SmoothMeter {
    rms_db: f32,
    peak_db: f32,
    peak_hold_until: Instant,
    display_db: f32,
}

impl SmoothMeter {
    fn new(init_db: f32) -> Self {
        Self {
            rms_db: init_db,
            peak_db: init_db,
            peak_hold_until: Instant::now(),
            display_db: init_db,
        }
    }

    fn step(&mut self, target_rms: f32, target_peak: f32, dt: f32, update_text: bool) -> bool {
        let clamped_rms = target_rms.clamp(-72.0, 0.0);
        let clamped_peak = target_peak.clamp(-72.0, 0.0);

        // Fast-ish ease-out rise (~65 ms), smooth studio VU release (~240 ms)
        let tau = if clamped_rms > self.rms_db { 0.065 } else { 0.24 };
        let alpha = 1.0 - (-dt / tau).exp();
        let prev_rms = self.rms_db;
        self.rms_db += (clamped_rms - self.rms_db) * alpha;

        let now = Instant::now();
        let prev_peak = self.peak_db;
        if clamped_peak >= self.peak_db {
            self.peak_db = clamped_peak;
            self.peak_hold_until = now + Duration::from_millis(650);
        } else if now >= self.peak_hold_until {
            // Smooth 18 dB/sec studio peak-hold decay
            self.peak_db = (self.peak_db - 18.0 * dt).max(clamped_peak);
        }

        if update_text {
            self.display_db = self.rms_db;
        }

        (self.rms_db - prev_rms).abs() > 0.05 || (self.peak_db - prev_peak).abs() > 0.05
    }
}

struct SmoothScalar {
    value: f32,
    display: f32,
}

impl SmoothScalar {
    fn new(v: f32) -> Self {
        Self {
            value: v,
            display: v,
        }
    }

    fn step(&mut self, target: f32, dt: f32, tau: f32, update_text: bool) -> bool {
        let prev = self.value;
        let alpha = 1.0 - (-dt / tau).exp();
        self.value += (target - self.value) * alpha;
        if update_text {
            self.display = self.value;
        }
        (self.value - prev).abs() > 0.03
    }
}

struct ControlPanelApp {
    client: Option<IpcClient>,
    config: AppConfig,
    status: EngineStatus,
    meters: MeterSnapshot,
    in_meter: SmoothMeter,
    out_meter: SmoothMeter,
    gr_meter: SmoothScalar,
    snr_smooth: SmoothScalar,
    dsp_ms_smooth: SmoothScalar,
    capture_devices: Vec<AudioDeviceInfo>,
    render_devices: Vec<AudioDeviceInfo>,
    last_calibration: Option<CalibrationResult>,
    connected: bool,
    error_banner: Option<String>,
    last_poll: Instant,
    last_frame: Instant,
    last_text_tick: Instant,
    dirty_config: bool,
    last_push: Instant,
}

impl ControlPanelApp {
    fn new() -> Self {
        let now = Instant::now();
        let mut app = Self {
            client: None,
            config: AppConfig::default(),
            status: EngineStatus::default(),
            meters: MeterSnapshot::default(),
            in_meter: SmoothMeter::new(-72.0),
            out_meter: SmoothMeter::new(-72.0),
            gr_meter: SmoothScalar::new(0.0),
            snr_smooth: SmoothScalar::new(0.0),
            dsp_ms_smooth: SmoothScalar::new(0.6),
            capture_devices: Vec::new(),
            render_devices: Vec::new(),
            last_calibration: None,
            connected: false,
            error_banner: None,
            last_poll: now - Duration::from_secs(1),
            last_frame: now,
            last_text_tick: now,
            dirty_config: false,
            last_push: now,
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
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().clamp(0.004, 0.15);
        self.last_frame = now;

        // Gentle 10 Hz IPC polling (100 ms) — 3x lower IPC overhead than v0.2.0
        if self.last_poll.elapsed() >= Duration::from_millis(100) {
            self.last_poll = now;
            if self.connected {
                self.poll_meters();
            }
        }

        // Calm 4 Hz numeric dB text readout refresh so numbers never flicker
        let update_text = self.last_text_tick.elapsed() >= Duration::from_millis(250);
        if update_text {
            self.last_text_tick = now;
        }

        let mut animating = false;
        animating |= self
            .in_meter
            .step(self.meters.in_rms_db, self.meters.in_peak_db, dt, update_text);
        animating |= self.out_meter.step(
            self.meters.out_rms_db,
            self.meters.out_peak_db,
            dt,
            update_text,
        );
        animating |= self
            .gr_meter
            .step(self.meters.gain_reduction_db, dt, 0.14, update_text);
        animating |= self
            .snr_smooth
            .step(self.meters.lsnr_db, dt, 0.35, update_text);
        animating |= self
            .dsp_ms_smooth
            .step(self.meters.dsp_time_us / 1000.0, dt, 0.5, update_text);

        // Adaptive repaint cadence: 30 FPS smooth glide while needles move, 10 FPS when calm
        let next_repaint = if animating || self.meters.calibrating {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(100)
        };
        ctx.request_repaint_after(next_repaint);

        if self.dirty_config && self.last_push.elapsed() >= Duration::from_millis(60) {
            self.push_config();
        }

        // === BOTTOM STATUS BAR ===
        egui::TopBottomPanel::bottom("t58_footer")
            .exact_height(26.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(13, 15, 18))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(14, 4)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let ai_tag = match self.config.dsp.denoiser_mode {
                        DenoiserMode::DeepFilter => "DeepFilterNet3",
                        DenoiserMode::Rnnoise => "RNNoise",
                        DenoiserMode::Off => "AI Off",
                    };
                    let chain = format!(
                        "Chain: Input → {} → {} → {}{} → Comp → VB-Cable",
                        if self.config.dsp.dehum_enabled {
                            format!("De-Hum {:.0}Hz", self.config.dsp.mains_freq_hz)
                        } else {
                            "Direct".into()
                        },
                        ai_tag,
                        if self.config.dsp.exciter_enabled {
                            "Exciter → "
                        } else {
                            ""
                        },
                        if self.config.dsp.eq_enabled { "5-Band EQ" } else { "Flat" },
                    );
                    ui.label(RichText::new(chain).size(11.0).color(TEXT_MUTED));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let health_col = if self.meters.underruns == 0 {
                            EMERALD
                        } else {
                            AMBER
                        };
                        ui.label(
                            RichText::new(format!(
                                "48 kHz  •  {} underruns  •  v{}",
                                self.meters.underruns,
                                env!("CARGO_PKG_VERSION")
                            ))
                            .size(11.0)
                            .monospace()
                            .color(health_col),
                        );
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_CHASSIS).inner_margin(Margin::same(12)))
            .show(ctx, |ui| {
                // === TOP TRANSPORT & PRESET BAR ===
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("T58 MIC DSP")
                            .size(17.0)
                            .strong()
                            .color(TEXT_MAIN),
                    );
                    ui.add_space(6.0);

                    let active = self.config.dsp.enabled;
                    let btn_text = if active { "ACTIVE" } else { "BYPASSED" };
                    let btn_fill = if active {
                        AMBER
                    } else {
                        Color32::from_rgb(52, 57, 65)
                    };
                    let txt_col = if active { Color32::BLACK } else { TEXT_MAIN };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(btn_text).strong().color(txt_col))
                                .fill(btn_fill)
                                .corner_radius(CornerRadius::same(4))
                                .min_size(Vec2::new(86.0, 24.0)),
                        )
                        .clicked()
                    {
                        self.config.dsp.enabled = !self.config.dsp.enabled;
                        self.push_config();
                    }

                    ui.add_space(8.0);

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
                                "E-CORE ({})  |  {:.1} ms",
                                self.status.e_core_count, self.dsp_ms_smooth.display
                            )
                        } else {
                            format!("CPU  |  {:.1} ms", self.dsp_ms_smooth.display)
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

                ui.add_space(8.0);

                // === SMOOTH STUDIO METER BRIDGE ===
                panel_card(ui, |ui| {
                    ui.columns(3, |cols| {
                        draw_smooth_db_meter(
                            &mut cols[0],
                            "RAW INPUT",
                            &self.in_meter,
                            SLATE_BAR,
                        );
                        draw_smooth_db_meter(
                            &mut cols[1],
                            "ENHANCED OUTPUT",
                            &self.out_meter,
                            EMERALD,
                        );

                        cols[2].vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("COMP GR").size(10.5).color(TEXT_MUTED));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "-{:.1} dB  |  SNR {:+.0} dB",
                                                self.gr_meter.display.max(0.0),
                                                self.snr_smooth.display
                                            ))
                                            .size(10.5)
                                            .monospace()
                                            .color(AMBER),
                                        );
                                    },
                                );
                            });
                            let gr_frac = (self.gr_meter.value / 18.0).clamp(0.0, 1.0);
                            draw_meter_bar(ui, gr_frac, None, CORAL);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("0").size(9.0).monospace().color(TEXT_MUTED));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new("-18 dB")
                                                .size(9.0)
                                                .monospace()
                                                .color(TEXT_MUTED),
                                        );
                                    },
                                );
                            });
                        });
                    });

                    ui.add_space(4.0);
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

                        ui.add_space(10.0);
                        if ui
                            .checkbox(
                                &mut self.config.monitor_enabled,
                                "Listen (off while recording)",
                            )
                            .changed()
                        {
                            self.push_config();
                        }

                        ui.add_space(10.0);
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
                                        "Floor {:.0} dB • {:.0} Hz",
                                        cal.noise_floor_db, cal.detected_mains_hz
                                    ))
                                    .size(10.5)
                                    .color(TEXT_MUTED),
                                );
                            }
                        });
                    });
                });

                ui.add_space(8.0);

                // === BALANCED 2-COLUMN STUDIO RACK (FULL-WIDTH CARDS) ===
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

                            egui::Grid::new("routing_grid")
                                .num_columns(2)
                                .spacing([8.0, 5.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("Input Mic").size(12.0).color(TEXT_MUTED));
                                    egui::ComboBox::from_id_salt("cb_in_mic")
                                        .width(245.0)
                                        .selected_text(truncate(&cur_in, 32))
                                        .show_ui(ui, |ui| {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.input_device_id,
                                                    None,
                                                    "Auto (Physical Mic)",
                                                )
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
                                    ui.end_row();

                                    ui.label(RichText::new("Virtual Out").size(12.0).color(TEXT_MUTED));
                                    egui::ComboBox::from_id_salt("cb_out_mic")
                                        .width(245.0)
                                        .selected_text(truncate(&cur_out, 32))
                                        .show_ui(ui, |ui| {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.output_device_id,
                                                    None,
                                                    "Auto (VB-Cable)",
                                                )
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
                                    ui.end_row();
                                });

                            ui.add_space(3.0);
                            ui.label(
                                RichText::new(
                                    "Use 'CABLE Output (VB-Audio Virtual Cable)' in Discord & ReLive.",
                                )
                                .size(10.5)
                                .color(TEXT_MUTED),
                            );
                        });

                        ui.add_space(8.0);

                        panel_card(ui, |ui| {
                            section_title(ui, "NOISE, HUM & REVERB");

                            ui.horizontal(|ui| {
                                ui.label(RichText::new("AI Engine").size(12.0).color(TEXT_MUTED));
                                ui.add_space(6.0);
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

                            egui::Grid::new("noise_grid")
                                .num_columns(2)
                                .spacing([8.0, 5.0])
                                .show(ui, |ui| {
                                    if self.config.dsp.denoiser_mode == DenoiserMode::DeepFilter {
                                        ui.label(
                                            RichText::new("Max Denoise").size(12.0).color(TEXT_MUTED),
                                        );
                                        changed |= ui
                                            .add(
                                                egui::Slider::new(
                                                    &mut self.config.dsp.df_atten_lim_db,
                                                    12.0..=100.0,
                                                )
                                                .fixed_decimals(0)
                                                .suffix(" dB"),
                                            )
                                            .changed();
                                        ui.end_row();

                                        ui.label(
                                            RichText::new("Dereverb").size(12.0).color(TEXT_MUTED),
                                        );
                                        changed |= ui
                                            .add(
                                                egui::Slider::new(
                                                    &mut self.config.dsp.df_post_filter_beta,
                                                    0.0..=0.05,
                                                )
                                                .fixed_decimals(3),
                                            )
                                            .changed();
                                        ui.end_row();
                                    }

                                    changed |= ui
                                        .checkbox(&mut self.config.dsp.hpf_enabled, "High-Pass")
                                        .changed();
                                    changed |= ui
                                        .add(
                                            egui::Slider::new(
                                                &mut self.config.dsp.hpf_freq_hz,
                                                50.0..=130.0,
                                            )
                                            .fixed_decimals(0)
                                            .suffix(" Hz"),
                                        )
                                        .changed();
                                    ui.end_row();

                                    changed |= ui
                                        .checkbox(&mut self.config.dsp.dehum_enabled, "De-Hum")
                                        .changed();
                                    ui.horizontal(|ui| {
                                        changed |= ui
                                            .selectable_value(
                                                &mut self.config.dsp.mains_freq_hz,
                                                50.0,
                                                "50 Hz (EU/RU)",
                                            )
                                            .changed();
                                        changed |= ui
                                            .selectable_value(
                                                &mut self.config.dsp.mains_freq_hz,
                                                60.0,
                                                "60 Hz (US)",
                                            )
                                            .changed();
                                    });
                                    ui.end_row();

                                    changed |= ui
                                        .checkbox(&mut self.config.dsp.expander_enabled, "Soft Gate")
                                        .changed();
                                    changed |= ui
                                        .add(
                                            egui::Slider::new(
                                                &mut self.config.dsp.expander_threshold_db,
                                                -65.0..=-25.0,
                                            )
                                            .fixed_decimals(1)
                                            .suffix(" dB"),
                                        )
                                        .changed();
                                    ui.end_row();
                                });
                        });
                    });

                    // RIGHT COLUMN: Voice Sculpting EQ + Broadcast Dynamics
                    cols[1].vertical(|ui| {
                        panel_card(ui, |ui| {
                            ui.horizontal(|ui| {
                                section_title(ui, "VOICE SCULPTING & EXCITER");
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        changed |=
                                            ui.checkbox(&mut self.config.dsp.eq_enabled, "EQ").changed();
                                        changed |= ui
                                            .checkbox(&mut self.config.dsp.exciter_enabled, "Exciter")
                                            .changed();
                                    },
                                );
                            });

                            egui::Grid::new("eq_grid")
                                .num_columns(2)
                                .spacing([8.0, 5.0])
                                .show(ui, |ui| {
                                    changed |= slider_row(
                                        ui,
                                        "Warmth (135 Hz)",
                                        &mut self.config.dsp.eq_warmth_db,
                                        -6.0..=8.0,
                                        " dB",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "De-Box (420 Hz)",
                                        &mut self.config.dsp.eq_debox_db,
                                        -10.0..=4.0,
                                        " dB",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "Presence (2.9 kHz)",
                                        &mut self.config.dsp.eq_presence_db,
                                        -6.0..=8.0,
                                        " dB",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "Air Shelf (7.5 kHz)",
                                        &mut self.config.dsp.eq_air_db,
                                        -6.0..=8.0,
                                        " dB",
                                    );
                                    let mut exc_pct = self.config.dsp.exciter_air * 100.0;
                                    ui.label(
                                        RichText::new("Air Exciter").size(12.0).color(TEXT_MUTED),
                                    );
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut exc_pct, 0.0..=100.0)
                                                .fixed_decimals(0)
                                                .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        self.config.dsp.exciter_air = (exc_pct / 100.0).clamp(0.0, 1.0);
                                        changed = true;
                                    }
                                    ui.end_row();
                                });
                        });

                        ui.add_space(8.0);

                        panel_card(ui, |ui| {
                            ui.horizontal(|ui| {
                                section_title(ui, "BROADCAST DYNAMICS");
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        changed |= ui
                                            .checkbox(&mut self.config.dsp.compressor_enabled, "Comp")
                                            .changed();
                                        changed |= ui
                                            .checkbox(&mut self.config.dsp.deesser_enabled, "De-Ess")
                                            .changed();
                                    },
                                );
                            });

                            egui::Grid::new("dyn_grid")
                                .num_columns(2)
                                .spacing([8.0, 5.0])
                                .show(ui, |ui| {
                                    changed |= slider_row(
                                        ui,
                                        "Mic Pre-Gain",
                                        &mut self.config.dsp.pre_gain_db,
                                        0.0..=24.0,
                                        " dB",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "Comp Thresh",
                                        &mut self.config.dsp.comp_threshold_db,
                                        -36.0..=-8.0,
                                        " dB",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "Comp Ratio",
                                        &mut self.config.dsp.comp_ratio,
                                        1.5..=6.0,
                                        ":1",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "Makeup Gain",
                                        &mut self.config.dsp.comp_makeup_db,
                                        0.0..=16.0,
                                        " dB",
                                    );
                                    changed |= slider_row(
                                        ui,
                                        "Output Trim",
                                        &mut self.config.dsp.output_gain_db,
                                        -12.0..=12.0,
                                        " dB",
                                    );
                                });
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

fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) -> bool {
    ui.label(RichText::new(label).size(12.0).color(TEXT_MUTED));
    let changed = ui
        .add(
            egui::Slider::new(val, range)
                .fixed_decimals(1)
                .suffix(suffix),
        )
        .changed();
    ui.end_row();
    changed
}

fn panel_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            // Force full column width so stacked cards align flush
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(11.0).strong().color(AMBER));
}

fn draw_smooth_db_meter(ui: &mut egui::Ui, label: &str, meter: &SmoothMeter, base_color: Color32) {
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).size(10.5).color(TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{:.1} dB", meter.display_db.max(-72.0)))
                        .size(10.5)
                        .monospace()
                        .color(TEXT_MAIN),
                );
            });
        });
        let rms_frac = ((meter.rms_db + 72.0) / 72.0).clamp(0.0, 1.0);
        let peak_frac = ((meter.peak_db + 72.0) / 72.0).clamp(0.0, 1.0);
        let bar_color = if meter.peak_db > -2.5 {
            CORAL
        } else if meter.peak_db > -10.0 {
            AMBER
        } else {
            base_color
        };
        draw_meter_bar(ui, rms_frac, Some(peak_frac), bar_color);
        ui.horizontal(|ui| {
            ui.label(RichText::new("-72").size(9.0).monospace().color(TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new("0 dB").size(9.0).monospace().color(TEXT_MUTED));
            });
        });
    });
}

fn draw_meter_bar(ui: &mut egui::Ui, frac: f32, peak_frac: Option<f32>, color: Color32) {
    let desired = Vec2::new(ui.available_width(), 11.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let p = ui.painter();

    p.rect_filled(rect, CornerRadius::same(3), BG_WELL);

    // Subtle studio tick marks at 25%, 50%, 75%
    for t in [0.25_f32, 0.50, 0.75] {
        let tx = rect.left() + rect.width() * t;
        p.line_segment(
            [egui::pos2(tx, rect.top() + 1.0), egui::pos2(tx, rect.bottom() - 1.0)],
            Stroke::new(1.0_f32, Color32::from_rgb(28, 32, 38)),
        );
    }

    if frac > 0.004 {
        let filled = egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.left() + rect.width() * frac, rect.bottom()),
        );
        p.rect_filled(filled, CornerRadius::same(3), color);
    }

    if let Some(pf) = peak_frac {
        if pf > 0.01 {
            let px = rect.left() + rect.width() * pf;
            p.line_segment(
                [egui::pos2(px, rect.top() + 1.0), egui::pos2(px, rect.bottom() - 1.0)],
                Stroke::new(2.0_f32, TEXT_MAIN),
            );
        }
    }

    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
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
