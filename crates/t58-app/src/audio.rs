use crate::affinity::{configure_dsp_thread, elevate_io_thread, AffinityReport};
use crate::config::AppConfig;
use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use t58_dsp::calibrator::CalibrationResult;
use t58_dsp::config::{DspConfig, FRAME_SIZE, SAMPLE_RATE};
use t58_dsp::meters::AtomicMeters;
use t58_dsp::MicProcessor;
use wasapi::{initialize_mta, Device, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_virtual_cable: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineStatus {
    pub running: bool,
    pub input_name: String,
    pub output_name: String,
    pub monitor_name: String,
    pub pinned_e_cores: bool,
    pub e_core_count: usize,
    pub mmcss_active: bool,
    pub last_error: Option<String>,
}

pub fn list_devices(direction: Direction) -> Result<Vec<AudioDeviceInfo>> {
    let _ = initialize_mta();
    let enumerator = DeviceEnumerator::new()?;
    let col = enumerator.get_device_collection(direction)?;
    let count = col.get_nbr_devices()?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        if let Ok(dev) = col.get_device_at_index(i) {
            if let (Ok(id), Ok(name)) = (dev.get_id(), dev.get_friendlyname()) {
                let lower = name.to_lowercase();
                let is_virtual = lower.contains("vb-audio") || lower.contains("cable");
                out.push(AudioDeviceInfo {
                    id,
                    name,
                    is_virtual_cable: is_virtual,
                });
            }
        }
    }
    Ok(out)
}

fn find_input_device(enumerator: &DeviceEnumerator, preferred_id: Option<&str>) -> Result<(Device, String)> {
    if let Some(id) = preferred_id {
        if let Ok(dev) = enumerator.get_device(id) {
            let name = dev.get_friendlyname().unwrap_or_else(|_| id.to_string());
            return Ok((dev, name));
        }
    }
    // Prefer default capture device if it is NOT VB-Cable (prevent feedback loop!)
    if let Ok(dev) = enumerator.get_default_device(Direction::Capture) {
        let name = dev.get_friendlyname().unwrap_or_default();
        let lower = name.to_lowercase();
        if !lower.contains("vb-audio") && !lower.contains("cable") {
            return Ok((dev, name));
        }
    }
    // Otherwise pick first Realtek / physical capture device
    let col = enumerator.get_device_collection(Direction::Capture)?;
    let count = col.get_nbr_devices()?;
    let mut fallback: Option<(Device, String)> = None;
    for i in 0..count {
        if let Ok(dev) = col.get_device_at_index(i) {
            let name = dev.get_friendlyname().unwrap_or_default();
            let lower = name.to_lowercase();
            if lower.contains("vb-audio") || lower.contains("cable") {
                continue;
            }
            if lower.contains("realtek") || lower.contains("microphone") || lower.contains("микрофон") {
                return Ok((dev, name));
            }
            if fallback.is_none() {
                fallback = Some((dev, name));
            }
        }
    }
    fallback.ok_or_else(|| anyhow!("No physical microphone capture device found"))
}

fn find_output_device(enumerator: &DeviceEnumerator, preferred_id: Option<&str>) -> Result<(Device, String)> {
    if let Some(id) = preferred_id {
        if let Ok(dev) = enumerator.get_device(id) {
            let name = dev.get_friendlyname().unwrap_or_else(|_| id.to_string());
            return Ok((dev, name));
        }
    }
    // Auto-select standard 2-ch VB-Audio Virtual Cable render endpoint (avoid 16 Ch endpoint)
    let col = enumerator.get_device_collection(Direction::Render)?;
    let count = col.get_nbr_devices()?;
    let mut fallback_vb: Option<(Device, String)> = None;
    for i in 0..count {
        if let Ok(dev) = col.get_device_at_index(i) {
            let name = dev.get_friendlyname().unwrap_or_default();
            let lower = name.to_lowercase();
            if lower.contains("vb-audio") || lower.contains("cable") {
                if !lower.contains("16 ch") && !lower.contains("16ch") {
                    return Ok((dev, name));
                }
                if fallback_vb.is_none() {
                    fallback_vb = Some((dev, name));
                }
            }
        }
    }
    fallback_vb.ok_or_else(|| anyhow!("VB-Audio Virtual Cable render endpoint not found"))
}

fn find_monitor_device(enumerator: &DeviceEnumerator, preferred_id: Option<&str>) -> Option<(Device, String)> {
    if let Some(id) = preferred_id {
        if let Ok(dev) = enumerator.get_device(id) {
            let name = dev.get_friendlyname().unwrap_or_else(|_| id.to_string());
            return Some((dev, name));
        }
    }
    if let Ok(dev) = enumerator.get_default_device(Direction::Render) {
        let name = dev.get_friendlyname().unwrap_or_default();
        let lower = name.to_lowercase();
        if !lower.contains("vb-audio") && !lower.contains("cable") {
            return Some((dev, name));
        }
    }
    None
}

enum DspCommand {
    UpdateConfig(DspConfig),
    StartCalibration,
    SetMonitor(bool),
}

pub struct AudioEngine {
    stop_flag: Arc<AtomicBool>,
    monitor_flag: Arc<AtomicBool>,
    dsp_thread: Mutex<Option<thread::Thread>>,
    cmd_tx: Mutex<Option<std::sync::mpsc::Sender<DspCommand>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    pub meters: Arc<AtomicMeters>,
    pub status: Arc<Mutex<EngineStatus>>,
    pub last_calibration: Arc<Mutex<Option<CalibrationResult>>>,
    on_calibration: Arc<Mutex<Option<Box<dyn Fn(CalibrationResult) + Send + Sync>>>>,
}

impl AudioEngine {
    pub fn new() -> Self {
        Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            monitor_flag: Arc::new(AtomicBool::new(false)),
            dsp_thread: Mutex::new(None),
            cmd_tx: Mutex::new(None),
            threads: Mutex::new(Vec::new()),
            meters: Arc::new(AtomicMeters::new()),
            status: Arc::new(Mutex::new(EngineStatus::default())),
            last_calibration: Arc::new(Mutex::new(None)),
            on_calibration: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_calibration_callback<F>(&self, cb: F)
    where
        F: Fn(CalibrationResult) + Send + Sync + 'static,
    {
        *self.on_calibration.lock() = Some(Box::new(cb));
    }

    fn wake_dsp(&self) {
        if let Some(t) = self.dsp_thread.lock().as_ref() {
            t.unpark();
        }
    }

    pub fn update_dsp(&self, cfg: DspConfig) {
        if let Some(tx) = self.cmd_tx.lock().as_ref() {
            let _ = tx.send(DspCommand::UpdateConfig(cfg));
            self.wake_dsp();
        }
    }

    pub fn set_monitor_enabled(&self, enabled: bool) {
        self.monitor_flag.store(enabled, Ordering::Relaxed);
        if let Some(tx) = self.cmd_tx.lock().as_ref() {
            let _ = tx.send(DspCommand::SetMonitor(enabled));
            self.wake_dsp();
        }
    }

    pub fn start_calibration(&self) {
        if let Some(tx) = self.cmd_tx.lock().as_ref() {
            let _ = tx.send(DspCommand::StartCalibration);
            self.wake_dsp();
        }
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.wake_dsp();
        *self.dsp_thread.lock() = None;
        *self.cmd_tx.lock() = None;
        let mut handles = self.threads.lock();
        for h in handles.drain(..) {
            let _ = h.join();
        }
        self.status.lock().running = false;
    }

    pub fn start(&self, cfg: &AppConfig) -> Result<()> {
        self.stop();
        self.stop_flag.store(false, Ordering::SeqCst);

        let _ = initialize_mta();
        let enumerator = DeviceEnumerator::new()?;
        let (in_dev, in_name) = find_input_device(&enumerator, cfg.input_device_id.as_deref())?;
        let (out_dev, out_name) = find_output_device(&enumerator, cfg.output_device_id.as_deref())?;
        let mon_info = find_monitor_device(&enumerator, cfg.monitor_device_id.as_deref());

        let in_id = in_dev.get_id()?;
        let out_id = out_dev.get_id()?;
        let (mon_id, mon_name) = match mon_info {
            Some((d, n)) => (d.get_id().ok(), n),
            None => (None, String::new()),
        };

        {
            let mut st = self.status.lock();
            st.running = true;
            st.input_name = in_name.clone();
            st.output_name = out_name.clone();
            st.monitor_name = mon_name.clone();
            st.last_error = None;
        }

        self.monitor_flag.store(cfg.monitor_enabled, Ordering::Relaxed);

        // Lock-free SPSC ring buffers (24 frames = 240 ms capacity)
        let cap_samples = FRAME_SIZE * 24;
        let (cap_prod, cap_cons) = RingBuffer::<f32>::new(cap_samples);
        let (ren_prod, ren_cons) = RingBuffer::<f32>::new(cap_samples);
        let (mon_prod, mon_cons) = RingBuffer::<f32>::new(cap_samples);

        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<DspCommand>();
        *self.cmd_tx.lock() = Some(cmd_tx);

        let mut handles = Vec::new();

        // 1. Spawn DSP worker thread FIRST (pinned to hybrid CPU E-cores) so Capture can unpark it directly
        let dsp_thread_handle = {
            let stop = Arc::clone(&self.stop_flag);
            let meters = Arc::clone(&self.meters);
            let status = Arc::clone(&self.status);
            let last_cal = Arc::clone(&self.last_calibration);
            let on_cal = Arc::clone(&self.on_calibration);
            let dsp_cfg = cfg.dsp.clone();
            let pin_e = cfg.pin_e_cores;
            let mon_enabled = cfg.monitor_enabled;

            let handle = thread::Builder::new()
                .name("t58-dsp-ecore".into())
                .spawn(move || {
                    let aff: AffinityReport = configure_dsp_thread(pin_e);
                    {
                        let mut st = status.lock();
                        st.pinned_e_cores = aff.pinned_to_e_cores;
                        st.e_core_count = aff.core_count;
                        st.mmcss_active = aff.mmcss_registered;
                    }
                    if let Err(e) = run_dsp_loop(
                        dsp_cfg,
                        mon_enabled,
                        cap_cons,
                        ren_prod,
                        mon_prod,
                        cmd_rx,
                        stop,
                        meters,
                        last_cal,
                        on_cal,
                    ) {
                        status.lock().last_error = Some(format!("DSP error: {e}"));
                    }
                })?;
            let th = handle.thread().clone();
            handles.push(handle);
            th
        };
        *self.dsp_thread.lock() = Some(dsp_thread_handle.clone());

        // 2. Capture thread (WASAPI event-driven; wakes DSP thread via instant unpark)
        {
            let stop = Arc::clone(&self.stop_flag);
            let meters = Arc::clone(&self.meters);
            let status = Arc::clone(&self.status);
            handles.push(
                thread::Builder::new()
                    .name("t58-capture".into())
                    .spawn(move || {
                        elevate_io_thread();
                        if let Err(e) =
                            run_capture_loop(&in_id, cap_prod, dsp_thread_handle, stop, meters)
                        {
                            status.lock().last_error = Some(format!("Capture error: {e}"));
                        }
                    })?,
            );
        }

        // 3. Render thread -> VB-Cable Input (WASAPI event-driven with 20ms jitter cushion)
        {
            let stop = Arc::clone(&self.stop_flag);
            let meters = Arc::clone(&self.meters);
            let status = Arc::clone(&self.status);
            handles.push(
                thread::Builder::new()
                    .name("t58-render".into())
                    .spawn(move || {
                        elevate_io_thread();
                        if let Err(e) =
                            run_render_loop(&out_id, ren_cons, stop, None, Some(meters))
                        {
                            status.lock().last_error = Some(format!("Render error: {e}"));
                        }
                    })?,
            );
        }

        // 4. Optional Monitor render thread -> Headphones/Speakers (flushes when disabled)
        if let Some(mid) = mon_id {
            let stop = Arc::clone(&self.stop_flag);
            let mon_flag = Arc::clone(&self.monitor_flag);
            handles.push(
                thread::Builder::new()
                    .name("t58-monitor".into())
                    .spawn(move || {
                        elevate_io_thread();
                        let _ = run_render_loop(&mid, mon_cons, stop, Some(mon_flag), None);
                    })?,
            );
        }

        *self.threads.lock() = handles;
        Ok(())
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_capture_loop(
    device_id: &str,
    mut prod: Producer<f32>,
    dsp_thread: thread::Thread,
    stop: Arc<AtomicBool>,
    meters: Arc<AtomicMeters>,
) -> Result<()> {
    let _ = initialize_mta();
    let enumerator = DeviceEnumerator::new()?;
    let device = enumerator.get_device(device_id)?;
    let mut audio_client = device.get_iaudioclient()?;

    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, 1, None);
    let blockalign = format.get_blockalign() as usize;
    let (def_time, _min_time) = audio_client.get_device_period()?;

    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: def_time,
    };
    audio_client.initialize_client(&format, Direction::Capture, mode, None)?;
    let h_event = audio_client.set_get_eventhandle()?;
    let capture_client = audio_client.get_audiocaptureclient()?;

    let mut raw_buf = vec![0u8; SAMPLE_RATE * blockalign / 10]; // 100ms scratch buffer
    audio_client.start_stream()?;

    while !stop.load(Ordering::Relaxed) {
        if h_event.wait_for_event(50).is_err() {
            continue;
        }
        loop {
            match capture_client.get_next_packet_size()? {
                Some(0) | None => break,
                Some(packet_frames) => {
                    let bytes_needed = (packet_frames as usize) * blockalign;
                    if raw_buf.len() < bytes_needed {
                        raw_buf.resize(bytes_needed, 0);
                    }
                    let (frames_read, info) =
                        capture_client.read_from_device(&mut raw_buf[..bytes_needed])?;
                    let n = frames_read as usize;
                    if n == 0 {
                        break;
                    }

                    let avail = prod.slots();
                    if avail < n {
                        meters.inc_overrun();
                    }
                    let to_write = n.min(avail);
                    if let Ok(mut chunk) = prod.write_chunk_uninit(to_write) {
                        let (s1, s2) = chunk.as_mut_slices();
                        let mut idx = 0usize;
                        for dst in s1.iter_mut() {
                            let val = if info.flags.silent {
                                0.0
                            } else {
                                let o = idx * 4;
                                f32::from_le_bytes([
                                    raw_buf[o],
                                    raw_buf[o + 1],
                                    raw_buf[o + 2],
                                    raw_buf[o + 3],
                                ])
                            };
                            dst.write(val);
                            idx += 1;
                        }
                        for dst in s2.iter_mut() {
                            let val = if info.flags.silent {
                                0.0
                            } else {
                                let o = idx * 4;
                                f32::from_le_bytes([
                                    raw_buf[o],
                                    raw_buf[o + 1],
                                    raw_buf[o + 2],
                                    raw_buf[o + 3],
                                ])
                            };
                            dst.write(val);
                            idx += 1;
                        }
                        unsafe {
                            chunk.commit_all();
                        }
                        // Immediately wake DSP thread (<50 us latency, no 15.6 ms Windows sleep jitter)
                        dsp_thread.unpark();
                    }
                }
            }
        }
    }

    let _ = audio_client.stop_stream();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_dsp_loop(
    initial_cfg: DspConfig,
    mut monitor_enabled: bool,
    mut cap_cons: Consumer<f32>,
    mut ren_prod: Producer<f32>,
    mut mon_prod: Producer<f32>,
    cmd_rx: std::sync::mpsc::Receiver<DspCommand>,
    stop: Arc<AtomicBool>,
    meters: Arc<AtomicMeters>,
    last_cal: Arc<Mutex<Option<CalibrationResult>>>,
    on_cal: Arc<Mutex<Option<Box<dyn Fn(CalibrationResult) + Send + Sync>>>>,
) -> Result<()> {
    let mut processor = MicProcessor::new(initial_cfg, Some(Arc::clone(&meters)))?;
    let mut frame = [0.0_f32; FRAME_SIZE];

    while !stop.load(Ordering::Relaxed) {
        // Drain control commands without blocking
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DspCommand::UpdateConfig(cfg) => {
                    let _ = processor.update_config(cfg);
                }
                DspCommand::StartCalibration => {
                    processor.start_calibration();
                }
                DspCommand::SetMonitor(en) => {
                    monitor_enabled = en;
                }
            }
        }

        // Prevent latency buildup if capture runs far ahead (> 8 frames = 80 ms)
        let queued = cap_cons.slots();
        if queued > FRAME_SIZE * 8 {
            let drop_n = queued - FRAME_SIZE * 2;
            if let Ok(chunk) = cap_cons.read_chunk(drop_n) {
                chunk.commit_all();
            }
        }

        if cap_cons.slots() < FRAME_SIZE {
            // Event-driven park: woken instantaneously by Capture's unpark()
            thread::park_timeout(Duration::from_millis(20));
            continue;
        }

        while cap_cons.slots() >= FRAME_SIZE && !stop.load(Ordering::Relaxed) {
            if let Ok(chunk) = cap_cons.read_chunk(FRAME_SIZE) {
                let (s1, s2) = chunk.as_slices();
                let n1 = s1.len();
                frame[..n1].copy_from_slice(s1);
                if !s2.is_empty() {
                    frame[n1..].copy_from_slice(s2);
                }
                chunk.commit_all();
            }

            if let Some(cal_res) = processor.process_frame(&mut frame) {
                *last_cal.lock() = Some(cal_res.clone());
                if let Some(cb) = on_cal.lock().as_ref() {
                    cb(cal_res);
                }
            }

            // Push to virtual mic render queue
            if ren_prod.slots() >= FRAME_SIZE {
                if let Ok(mut chunk) = ren_prod.write_chunk_uninit(FRAME_SIZE) {
                    let (d1, d2) = chunk.as_mut_slices();
                    let n1 = d1.len();
                    for (dst, &src) in d1.iter_mut().zip(&frame[..n1]) {
                        dst.write(src);
                    }
                    for (dst, &src) in d2.iter_mut().zip(&frame[n1..]) {
                        dst.write(src);
                    }
                    unsafe {
                        chunk.commit_all();
                    }
                }
            } else {
                meters.inc_overrun();
            }

            // Push to monitor queue only when monitor is actively enabled
            if monitor_enabled && mon_prod.slots() >= FRAME_SIZE {
                if let Ok(mut chunk) = mon_prod.write_chunk_uninit(FRAME_SIZE) {
                    let (d1, d2) = chunk.as_mut_slices();
                    let n1 = d1.len();
                    for (dst, &src) in d1.iter_mut().zip(&frame[..n1]) {
                        dst.write(src);
                    }
                    for (dst, &src) in d2.iter_mut().zip(&frame[n1..]) {
                        dst.write(src);
                    }
                    unsafe {
                        chunk.commit_all();
                    }
                }
            }
        }
    }

    Ok(())
}

fn run_render_loop(
    device_id: &str,
    mut cons: Consumer<f32>,
    stop: Arc<AtomicBool>,
    gate_flag: Option<Arc<AtomicBool>>,
    meters: Option<Arc<AtomicMeters>>,
) -> Result<()> {
    let _ = initialize_mta();
    let enumerator = DeviceEnumerator::new()?;
    let device = enumerator.get_device(device_id)?;
    let mut audio_client = device.get_iaudioclient()?;

    // 48 kHz 32-bit float stereo (mono duplicated L=R for full compatibility)
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, 2, None);
    let blockalign = format.get_blockalign() as usize; // 8 bytes per stereo f32 frame
    let (def_time, _min_time) = audio_client.get_device_period()?;

    // 3x device period (~30 ms) shared buffer absorbs OS scheduling jitter cleanly
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: def_time * 3,
    };
    audio_client.initialize_client(&format, Direction::Render, mode, None)?;
    let h_event = audio_client.set_get_eventhandle()?;
    let buffer_frames = audio_client.get_buffer_size()? as usize;
    let render_client = audio_client.get_audiorenderclient()?;

    // Pre-fill buffer with silence before starting stream
    let mut out_bytes = vec![0u8; buffer_frames * blockalign];
    render_client.write_to_device(&out_bytes, None)?;
    audio_client.start_stream()?;

    // Wait for 2 frames (20 ms) of DSP output to build a jitter cushion before draining
    let mut primed = false;

    while !stop.load(Ordering::Relaxed) {
        if h_event.wait_for_event(50).is_err() {
            continue;
        }
        let padding = audio_client.get_current_padding()? as usize;
        let frames_to_write = buffer_frames.saturating_sub(padding);
        if frames_to_write == 0 {
            continue;
        }

        let needed_bytes = frames_to_write * blockalign;
        if out_bytes.len() < needed_bytes {
            out_bytes.resize(needed_bytes, 0);
        }
        let slice = &mut out_bytes[..needed_bytes];

        // If this is the optional monitor stream and monitor is OFF, drain stale queue & output silence
        if let Some(ref flag) = gate_flag {
            if !flag.load(Ordering::Relaxed) {
                let stale = cons.slots();
                if stale > 0 {
                    if let Ok(chunk) = cons.read_chunk(stale) {
                        chunk.commit_all();
                    }
                }
                primed = false;
                slice.fill(0);
                render_client.write_to_device(slice, None)?;
                continue;
            }
        }

        // Prevent long-term clock drift (> 80 ms queued -> trim down to 30 ms)
        let queued = cons.slots();
        if queued > FRAME_SIZE * 8 {
            let drop_n = queued - FRAME_SIZE * 3;
            if let Ok(chunk) = cons.read_chunk(drop_n) {
                chunk.commit_all();
            }
        }

        let avail = cons.slots();
        if !primed {
            if avail < FRAME_SIZE * 2 {
                slice.fill(0);
                render_client.write_to_device(slice, None)?;
                continue;
            }
            primed = true;
        }

        let take = avail.min(frames_to_write);

        if take > 0 {
            if let Ok(chunk) = cons.read_chunk(take) {
                let (s1, s2) = chunk.as_slices();
                let mut pos = 0usize;
                for &sample in s1.iter().chain(s2.iter()) {
                    let b = sample.to_le_bytes();
                    let o = pos * 8;
                    slice[o..o + 4].copy_from_slice(&b);
                    slice[o + 4..o + 8].copy_from_slice(&b);
                    pos += 1;
                }
                chunk.commit_all();
            }
        }

        if take < frames_to_write {
            if let Some(ref m) = meters {
                m.inc_underrun();
            }
            slice[take * 8..].fill(0);
            // Re-prime 20 ms jitter cushion after a genuine underrun
            if avail == 0 {
                primed = false;
            }
        }

        render_client.write_to_device(slice, None)?;
    }

    let _ = audio_client.stop_stream();
    Ok(())
}
