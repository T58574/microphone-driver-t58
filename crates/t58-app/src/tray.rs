use crate::audio::AudioEngine;
use crate::config::{set_autostart, AppConfig};
use anyhow::Result;
use parking_lot::Mutex;
use std::process::Command;
use std::sync::Arc;
use t58_dsp::config::{DspConfig, PresetId};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

/// Generate a crisp 32x32 studio microphone RGBA icon procedurally
/// (amber-gold active badge, muted slate when bypassed).
pub fn build_mic_icon(active: bool) -> Icon {
    const W: usize = 32;
    const H: usize = 32;
    let mut rgba = vec![0u8; W * H * 4];

    let accent = if active {
        [232u8, 168u8, 56u8, 255u8] // Studio Amber-Gold
    } else {
        [120u8, 128u8, 140u8, 255u8] // Bypassed Slate
    };
    let bg = [20u8, 23u8, 28u8, 255u8];
    let ring = if active {
        [46u8, 196u8, 134u8, 255u8] // Emerald ring accent
    } else {
        [70u8, 76u8, 86u8, 255u8]
    };

    for y in 0..H {
        for x in 0..W {
            let fx = x as f32 - 15.5;
            let fy = y as f32 - 15.5;
            let dist = (fx * fx + fy * fy).sqrt();
            let idx = (y * W + x) * 4;

            // Circular badge background with crisp border
            if dist <= 15.0 {
                let col = if dist >= 13.4 { ring } else { bg };
                rgba[idx..idx + 4].copy_from_slice(&col);
            }

            // Studio condenser capsule (centered rounded pill)
            let in_capsule = fx.abs() <= 3.6 && fy >= -8.5 && fy <= 1.5
                || (fx * fx + (fy + 8.5).powi(2)).sqrt() <= 3.6
                || (fx * fx + (fy - 1.5).powi(2)).sqrt() <= 3.6;

            // U-shaped shock-mount yoke around capsule
            let arc_r = (fx * fx + (fy - 1.2).powi(2)).sqrt();
            let in_yoke = fy >= 1.2 && arc_r >= 5.5 && arc_r <= 7.2
                || (fx.abs() >= 5.5 && fx.abs() <= 7.2 && fy >= -1.5 && fy <= 1.5);

            // Stand stem + base
            let in_stem = fx.abs() <= 1.0 && fy >= 7.0 && fy <= 10.6;
            let in_base = fx.abs() <= 4.5 && fy >= 10.0 && fy <= 11.6;

            if in_capsule || in_yoke || in_stem || in_base {
                rgba[idx..idx + 4].copy_from_slice(&accent);
            }
        }
    }

    Icon::from_rgba(rgba, W as u32, H as u32).expect("valid 32x32 RGBA icon")
}

pub fn spawn_ui_window() {
    if crate::ui::focus_existing_ui_window() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe).arg("--ui").spawn();
    }
}

pub fn run_tray_loop(
    engine: Arc<AudioEngine>,
    config: Arc<Mutex<AppConfig>>,
) -> Result<()> {
    let menu = Menu::new();

    let open_item = MenuItem::new("Open T58 Studio Panel", true, None);
    let enabled_now = config.lock().dsp.enabled;
    let toggle_item = CheckMenuItem::new("Processing Active", true, enabled_now, None);
    let sep1 = PredefinedMenuItem::separator();

    let p_studio = MenuItem::new("Preset: Studio Warm", true, None);
    let p_clean = MenuItem::new("Preset: Clean Voice", true, None);
    let p_radio = MenuItem::new("Preset: Broadcast Radio", true, None);
    let p_light = MenuItem::new("Preset: Ultra Light (RNNoise)", true, None);
    let sep2 = PredefinedMenuItem::separator();

    let cal_item = MenuItem::new("Auto-Calibrate Noise (2.5s)", true, None);
    let autostart_now = config.lock().autostart;
    let autostart_item = CheckMenuItem::new("Start with Windows", true, autostart_now, None);
    let sep3 = PredefinedMenuItem::separator();
    let quit_item = MenuItem::new("Quit T58 Mic", true, None);

    menu.append(&open_item)?;
    menu.append(&toggle_item)?;
    menu.append(&sep1)?;
    menu.append(&p_studio)?;
    menu.append(&p_clean)?;
    menu.append(&p_radio)?;
    menu.append(&p_light)?;
    menu.append(&sep2)?;
    menu.append(&cal_item)?;
    menu.append(&autostart_item)?;
    menu.append(&sep3)?;
    menu.append(&quit_item)?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("T58 Mic DSP — Active (48 kHz E-Core)")
        .with_icon(build_mic_icon(enabled_now))
        .build()?;

    let open_id = open_item.id().clone();
    let toggle_id = toggle_item.id().clone();
    let p_studio_id = p_studio.id().clone();
    let p_clean_id = p_clean.id().clone();
    let p_radio_id = p_radio.id().clone();
    let p_light_id = p_light.id().clone();
    let cal_id = cal_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let quit_id = quit_item.id().clone();

    let menu_rx = MenuEvent::receiver();
    let tray_rx = TrayIconEvent::receiver();

    let mut last_enabled_icon = enabled_now;

    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
        };

        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            // Left-click tray icon -> open ephemeral Control Panel UI
            while let Ok(ev) = tray_rx.try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = ev
                {
                    spawn_ui_window();
                }
            }

            while let Ok(ev) = menu_rx.try_recv() {
                if ev.id == open_id {
                    spawn_ui_window();
                } else if ev.id == toggle_id {
                    let mut cfg = config.lock();
                    cfg.dsp.enabled = !cfg.dsp.enabled;
                    let en = cfg.dsp.enabled;
                    let dsp = cfg.dsp.clone();
                    let _ = cfg.save();
                    drop(cfg);
                    engine.update_dsp(dsp);
                    toggle_item.set_checked(en);
                } else if ev.id == p_studio_id
                    || ev.id == p_clean_id
                    || ev.id == p_radio_id
                    || ev.id == p_light_id
                {
                    let preset = if ev.id == p_studio_id {
                        PresetId::StudioWarm
                    } else if ev.id == p_clean_id {
                        PresetId::CleanVoice
                    } else if ev.id == p_radio_id {
                        PresetId::BroadcastRadio
                    } else {
                        PresetId::UltraLight
                    };
                    let mut cfg = config.lock();
                    let keep_notches = cfg.dsp.extra_notch_freqs_hz.clone();
                    let keep_mains = cfg.dsp.mains_freq_hz;
                    cfg.dsp = DspConfig::from_preset(preset);
                    cfg.dsp.extra_notch_freqs_hz = keep_notches;
                    cfg.dsp.mains_freq_hz = keep_mains;
                    let dsp = cfg.dsp.clone();
                    let _ = cfg.save();
                    drop(cfg);
                    engine.update_dsp(dsp);
                    toggle_item.set_checked(true);
                } else if ev.id == cal_id {
                    engine.start_calibration();
                } else if ev.id == autostart_id {
                    let mut cfg = config.lock();
                    let target = !cfg.autostart;
                    if set_autostart(target).is_ok() {
                        cfg.autostart = target;
                        let _ = cfg.save();
                        autostart_item.set_checked(target);
                    }
                } else if ev.id == quit_id {
                    engine.stop();
                    return Ok(());
                }
            }

            // Keep tray icon & checkbox synced if user changed state from the --ui window
            let cur_enabled = config.lock().dsp.enabled;
            if cur_enabled != last_enabled_icon {
                last_enabled_icon = cur_enabled;
                toggle_item.set_checked(cur_enabled);
                let _ = tray.set_icon(Some(build_mic_icon(cur_enabled)));
                let _ = tray.set_tooltip(Some(if cur_enabled {
                    "T58 Mic DSP — Active (48 kHz E-Core)"
                } else {
                    "T58 Mic DSP — Bypassed"
                }));
            }

            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (&mut tray, open_id, toggle_id, p_studio_id, p_clean_id, p_radio_id, p_light_id, cal_id, autostart_id, quit_id, menu_rx, tray_rx, last_enabled_icon);
        Ok(())
    }
}
