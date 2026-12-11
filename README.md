# T58 Mic DSP

Low-latency, real-time microphone enhancement daemon and studio control panel for Windows 11, written in Rust.

Designed to turn noisy analog 3.5 mm microphones (AC mains hum, preamp hiss, room boxiness, low gain) into clean, broadcast-ready voice across Discord, OBS, browsers, and games with minimal CPU and RAM footprint.

<img width="988" height="744" alt="изображение" src="https://github.com/user-attachments/assets/7c22b620-e991-40bd-ac8b-605c3bc0e0b6" />


## Architecture

- **Event-driven WASAPI I/O** (`48 kHz`, 10 ms frames) connected via lock-free SPSC ring buffers (`rtrb`) to a dedicated **DSP worker thread**.
- **Hybrid CPU E-Core Offloading**: Automatically detects efficiency cores via `GetSystemCpuSetInformation` (`SetThreadSelectedCpuSets`) and registers with Windows MMCSS (`Pro Audio`), keeping gaming P-cores untouched. Falls back cleanly on non-hybrid CPUs.
- **Zero-Idle-UI Footprint**: The background daemon runs in the Windows system tray with no GPU context. The native studio control panel (`--ui`) runs as an ephemeral process over loopback IPC (`127.0.0.1:47580`, overridable via `T58_IPC_ADDR`) and releases 100% of its UI/GPU memory when closed.
- **Virtual Microphone Output**: Routes enhanced audio into a WHQL-signed virtual audio cable (such as [VB-Audio Virtual Cable](https://vb-audio.com/Cable/)), so every application works without enabling Windows test-signing or breaking anti-cheats.

## DSP Pipeline (48 kHz, 10 ms frames, zero-alloc audio loop)

1. **Subsonic HPF (4th-order Butterworth, 82 Hz)** + **Harmonic De-Hum Notch Bank** (50/60 Hz + harmonics + calibrated tonal peaks)
2. **Input Pre-Gain** (brings quiet analog preamps into the neural model's optimal range)
3. **Neural Noise Suppression & Dereverb**:
   - **DeepFilterNet3** (`tract` pure-Rust inference, embedded full 48 kHz model, suppresses broadband hiss and room reverb cleanly)
   - **RNNoise** (`nnnoiseless` pure-Rust ultra-light mode)
4. **Soft-Knee Downward Expander / Gate** (optional; disabled by default with DeepFilterNet3 to avoid double-gating)
5. **Studio Harmonic Exciter & Tube Warmth** (synthesizes clean 3.3–12 kHz upper harmonics from intact vocal mids + 85–200 Hz proximity body to recover highs lost by budget analog capsules)
6. **5-Band Voice Sculpting EQ** (Warmth 135 Hz, De-Box 420 Hz + auto Anti-Nasal 880 Hz, Presence 2.9 kHz, Air Shelf 7.5 kHz)
7. **Split-Band De-Esser** (5.5–9 kHz dynamic sibilance control)
8. **Soft-Knee Broadcast Compressor** + **3 ms Lookahead True-Peak Limiter (-1.2 dBFS)**

## Quick Setup

1. Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (official WHQL-signed driver). Make sure your regular headphones or speakers remain your default Windows playback device.
2. Launch `t58-mic.exe` (it starts in the system tray, auto-detects your physical microphone and VB-Cable Input, and begins processing immediately).
3. Select **CABLE Output (VB-Audio Virtual Cable)** as your microphone in Discord, OBS, or Windows Sound Settings. In Discord, disable built-in Krisp / noise suppression to avoid double-processing.
4. Click the tray icon to open the Studio Control Panel and run **Auto-Calibrate Silence (2.5s)** so mains frequency (50/60 Hz), tonal peaks, and pre-gain match your mic. For louder USB condenser mics, lower **Mic Pre-Gain** (or switch to the `Clean` preset).

## CLI Usage

```powershell
# Run background E-core audio daemon with system tray icon
t58-mic.exe

# Open the lightweight Studio Control Panel
t58-mic.exe --ui

# List WASAPI capture and render devices
t58-mic.exe --devices

# Run offline A/B processing on a 48 kHz WAV recording
t58-mic.exe --process-wav input.wav output.wav studio-warm

# Stop a running daemon cleanly
t58-mic.exe --shutdown
```

Presets: `studio-warm` (default), `clean`, `radio`, `ultra-light`.

## Building

Requires Rust (`x86_64-pc-windows-msvc`) and Visual Studio Build Tools on Windows:

```powershell
$env:RUSTFLAGS = "-C target-cpu=native"
cargo build --release
```

## License

[MIT](LICENSE)
