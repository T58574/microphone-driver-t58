use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use t58_dsp::config::DspConfig;

pub const DEFAULT_IPC_ADDR: &str = "127.0.0.1:47580";

pub fn ipc_addr() -> String {
    std::env::var("T58_IPC_ADDR").unwrap_or_else(|_| DEFAULT_IPC_ADDR.to_string())
}
const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
const RUN_VALUE_NAME: &str = "T58MicDSP\0";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Preferred input capture device ID (None = auto-select Realtek / default physical mic)
    pub input_device_id: Option<String>,
    /// Preferred output virtual render device ID (None = auto-select VB-Cable Input)
    pub output_device_id: Option<String>,
    /// Optional monitor playback device ID (for "Listen to processed mic")
    pub monitor_device_id: Option<String>,
    pub monitor_enabled: bool,
    /// Pin DSP worker thread to efficiency (E) cores on hybrid CPUs
    pub pin_e_cores: bool,
    /// Start automatically with Windows
    pub autostart: bool,
    pub dsp: DspConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            input_device_id: None,
            output_device_id: None,
            monitor_device_id: None,
            monitor_enabled: false,
            pin_e_cores: true,
            autostart: false,
            dsp: DspConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("T58Mic").join("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let mut cfg = fs::read_to_string(&path)
            .ok()
            .and_then(|s| toml::from_str::<AppConfig>(&s).ok())
            .unwrap_or_default();
        cfg.autostart = is_autostart_enabled();
        cfg
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        fs::write(&path, content)?;
        Ok(())
    }
}

#[cfg(windows)]
pub fn is_autostart_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let subkey: Vec<u16> = RUN_KEY_PATH.encode_utf16().collect();
    let val_name: Vec<u16> = RUN_VALUE_NAME.encode_utf16().collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut cb: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut cb,
        );
        RegCloseKey(hkey);
        status == 0 && cb > 0
    }
}

#[cfg(windows)]
pub fn set_autostart(enabled: bool) -> Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };

    let subkey: Vec<u16> = RUN_KEY_PATH.encode_utf16().collect();
    let val_name: Vec<u16> = RUN_VALUE_NAME.encode_utf16().collect();
    let mut hkey: HKEY = std::ptr::null_mut();

    unsafe {
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if rc != 0 {
            anyhow::bail!("Failed to open HKCU Run registry key (err {})", rc);
        }

        let res = if enabled {
            let exe = std::env::current_exe()?;
            let cmd = format!("\"{}\" --tray\0", exe.display());
            let cmd_w: Vec<u16> = cmd.encode_utf16().collect();
            let byte_len = (cmd_w.len() * 2) as u32;
            let rc2 = RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                cmd_w.as_ptr() as *const u8,
                byte_len,
            );
            if rc2 != 0 {
                Err(anyhow::anyhow!("RegSetValueExW failed (err {})", rc2))
            } else {
                Ok(())
            }
        } else {
            let _ = RegDeleteValueW(hkey, val_name.as_ptr());
            Ok(())
        };

        RegCloseKey(hkey);
        res
    }
}

#[cfg(not(windows))]
pub fn is_autostart_enabled() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set_autostart(_enabled: bool) -> Result<()> {
    Ok(())
}
