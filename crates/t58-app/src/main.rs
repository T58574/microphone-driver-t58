#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod affinity;
mod audio;
mod config;
mod ipc;
mod tray;
mod ui;

use anyhow::{anyhow, Result};
use audio::{list_devices, AudioEngine};
use config::{set_autostart, AppConfig};
use ipc::{spawn_ipc_server, IpcClient, IpcRequest, IpcResponse};
use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use t58_dsp::config::{DspConfig, PresetId, FRAME_SIZE, SAMPLE_RATE};
use t58_dsp::MicProcessor;
use wasapi::Direction;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // Attach to parent console when invoked with CLI flags so terminal output is visible
    let is_cli = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--devices" | "--process-wav" | "--help" | "-h" | "--shutdown"
        )
    });
    if is_cli {
        attach_parent_console();
    }

    if let Err(e) = run(&args) {
        eprintln!("t58-mic error: {e:#}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "T58 Mic DSP — Low-Latency Real-Time Microphone Enhancer\n\n\
             Usage:\n\
               t58-mic.exe                               Run background E-core audio daemon + tray\n\
               t58-mic.exe --tray                        Same as default (autostart mode)\n\
               t58-mic.exe --ui                          Open lightweight Studio Control Panel\n\
               t58-mic.exe --devices                     List WASAPI capture & render endpoints\n\
               t58-mic.exe --process-wav <in> <out> [p]  Offline A/B WAV test (studio-warm|clean|radio|ultra-light)\n\
               t58-mic.exe --shutdown                    Stop a running daemon cleanly"
        );
        return Ok(());
    }

    if args.iter().any(|a| a == "--devices") {
        println!("=== CAPTURE DEVICES (Microphones) ===");
        for d in list_devices(Direction::Capture)? {
            println!("  [{}] {}{}", d.id, d.name, if d.is_virtual_cable { " (virtual)" } else { "" });
        }
        println!("\n=== RENDER DEVICES (Outputs / Virtual Cable Inputs) ===");
        for d in list_devices(Direction::Render)? {
            println!("  [{}] {}{}", d.id, d.name, if d.is_virtual_cable { " (virtual)" } else { "" });
        }
        return Ok(());
    }

    if let Some(pos) = args.iter().position(|a| a == "--process-wav") {
        let input = args
            .get(pos + 1)
            .ok_or_else(|| anyhow!("Missing <input.wav> path"))?;
        let output = args
            .get(pos + 2)
            .ok_or_else(|| anyhow!("Missing <output.wav> path"))?;
        let preset = match args.get(pos + 3).map(|s| s.as_str()) {
            Some("clean") | Some("clean-voice") => PresetId::CleanVoice,
            Some("radio") | Some("broadcast") => PresetId::BroadcastRadio,
            Some("ultra-light") | Some("rnnoise") => PresetId::UltraLight,
            _ => PresetId::StudioWarm,
        };
        return process_wav_offline(Path::new(input), Path::new(output), preset);
    }

    if args.iter().any(|a| a == "--shutdown") {
        if let Ok(mut c) = IpcClient::connect() {
            let _ = c.request(&IpcRequest::Shutdown);
            println!("Shutdown signal sent to running T58 Mic daemon.");
        } else {
            println!("No running T58 Mic daemon found.");
        }
        return Ok(());
    }

    if args.iter().any(|a| a == "--ui") {
        return ui::run_control_panel();
    }

    // Default / --tray mode: if a daemon is already running, just open the UI instead of duplicating
    if IpcClient::connect().is_ok() {
        if !args.iter().any(|a| a == "--tray") {
            tray::spawn_ui_window();
        }
        return Ok(());
    }

    run_daemon()
}

fn run_daemon() -> Result<()> {
    let config = Arc::new(Mutex::new(AppConfig::load()));
    let engine = Arc::new(AudioEngine::new());

    // Persist auto-calibration results back into config automatically
    {
        let cfg_ref = Arc::clone(&config);
        engine.set_calibration_callback(move |res| {
            let mut c = cfg_ref.lock();
            c.dsp.mains_freq_hz = res.detected_mains_hz;
            c.dsp.extra_notch_freqs_hz = res.tonal_peaks_hz;
            c.dsp.pre_gain_db = res.recommended_pre_gain_db;
            c.dsp.expander_threshold_db = res.recommended_expander_db;
            let _ = c.save();
        });
    }

    {
        let cfg_snapshot = config.lock().clone();
        if let Err(e) = engine.start(&cfg_snapshot) {
            engine.status.lock().last_error = Some(format!("{e}"));
        }
    }

    // Start local loopback IPC server for ephemeral --ui window & CLI commands
    {
        let eng = Arc::clone(&engine);
        let cfg = Arc::clone(&config);
        spawn_ipc_server(move |req| match req {
            IpcRequest::GetState => IpcResponse::State {
                config: cfg.lock().clone(),
                status: eng.status.lock().clone(),
                meters: eng.meters.snapshot(),
                capture_devices: list_devices(Direction::Capture).unwrap_or_default(),
                render_devices: list_devices(Direction::Render).unwrap_or_default(),
                last_calibration: eng.last_calibration.lock().clone(),
            },
            IpcRequest::GetMeters => IpcResponse::Meters {
                meters: eng.meters.snapshot(),
                status: eng.status.lock().clone(),
                last_calibration: eng.last_calibration.lock().clone(),
            },
            IpcRequest::UpdateConfig { config: new_cfg } => {
                let mut cur = cfg.lock();
                if new_cfg.autostart != cur.autostart {
                    let _ = set_autostart(new_cfg.autostart);
                }
                eng.update_dsp(new_cfg.dsp.clone());
                eng.set_monitor_enabled(new_cfg.monitor_enabled);
                *cur = new_cfg;
                let _ = cur.save();
                IpcResponse::Ok
            }
            IpcRequest::StartCalibration => {
                eng.start_calibration();
                IpcResponse::Ok
            }
            IpcRequest::RestartAudio => {
                let snap = cfg.lock().clone();
                match eng.start(&snap) {
                    Ok(()) => IpcResponse::Ok,
                    Err(e) => IpcResponse::Error {
                        message: format!("Audio restart failed: {e}"),
                    },
                }
            }
            IpcRequest::Shutdown => {
                eng.stop();
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    std::process::exit(0);
                });
                IpcResponse::Ok
            }
        })?;
    }

    tray::run_tray_loop(engine, config)
}

fn process_wav_offline(input: &Path, output: &Path, preset: PresetId) -> Result<()> {
    let mut reader = hound::WavReader::open(input)?;
    let spec = reader.spec();
    if spec.sample_rate != SAMPLE_RATE as u32 {
        anyhow::bail!(
            "Expected {} Hz WAV, got {} Hz",
            SAMPLE_RATE,
            spec.sample_rate
        );
    }

    // Decode input samples to mono f32 [-1.0, 1.0]
    let channels = spec.channels as usize;
    let raw_f32: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max_val = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / max_val)
                .collect()
        }
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };

    let mono: Vec<f32> = if channels == 1 {
        raw_f32
    } else {
        raw_f32
            .chunks_exact(channels)
            .map(|c| c.iter().sum::<f32>() / channels as f32)
            .collect()
    };

    let cfg = DspConfig::from_preset(preset);
    let mut proc = MicProcessor::new(cfg, None)?;

    let out_spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(output, out_spec)?;

    let t0 = Instant::now();
    let mut frames_done = 0usize;
    let mut buf = [0.0_f32; FRAME_SIZE];

    for chunk in mono.chunks(FRAME_SIZE) {
        buf.fill(0.0);
        buf[..chunk.len()].copy_from_slice(chunk);
        proc.process_frame(&mut buf);
        for &s in &buf[..chunk.len()] {
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            writer.write_sample(v)?;
        }
        frames_done += 1;
    }
    writer.finalize()?;

    let elapsed = t0.elapsed().as_secs_f64();
    let audio_secs = mono.len() as f64 / SAMPLE_RATE as f64;
    let rtf = elapsed / audio_secs.max(1e-6);
    println!(
        "Processed {:.2}s ({} frames) with preset '{}' in {:.3}s | RTF = {:.4} ({:.2}% of 1 core, {:.2} ms/frame)",
        audio_secs,
        frames_done,
        preset.display_name(),
        elapsed,
        rtf,
        rtf * 100.0,
        (elapsed / frames_done.max(1) as f64) * 1000.0
    );
    Ok(())
}

#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_parent_console() {}
