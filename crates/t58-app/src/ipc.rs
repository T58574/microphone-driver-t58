use crate::audio::{AudioDeviceInfo, EngineStatus};
use crate::config::{ipc_addr, AppConfig};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;
use t58_dsp::calibrator::CalibrationResult;
use t58_dsp::meters::MeterSnapshot;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    GetState,
    GetMeters,
    UpdateConfig { config: AppConfig },
    StartCalibration,
    RestartAudio,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IpcResponse {
    State {
        config: AppConfig,
        status: EngineStatus,
        meters: MeterSnapshot,
        capture_devices: Vec<AudioDeviceInfo>,
        render_devices: Vec<AudioDeviceInfo>,
        last_calibration: Option<CalibrationResult>,
    },
    Meters {
        meters: MeterSnapshot,
        status: EngineStatus,
        last_calibration: Option<CalibrationResult>,
    },
    Ok,
    Error {
        message: String,
    },
}

pub fn spawn_ipc_server<F>(handler: F) -> Result<()>
where
    F: Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static,
{
    let listener = TcpListener::bind(ipc_addr())?;
    let handler = Arc::new(handler);

    std::thread::Builder::new()
        .name("t58-ipc".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let h = Arc::clone(&handler);
                std::thread::spawn(move || {
                    let _ = handle_client(stream, &*h);
                });
            }
        })?;
    Ok(())
}

fn handle_client<F>(stream: TcpStream, handler: &F) -> Result<()>
where
    F: Fn(IpcRequest) -> IpcResponse,
{
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut writer = stream.try_clone()?;
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<IpcRequest>(&line) {
            Ok(req) => handler(req),
            Err(e) => IpcResponse::Error {
                message: format!("Invalid request: {e}"),
            },
        };
        let mut encoded = serde_json::to_string(&resp)?;
        encoded.push('\n');
        writer.write_all(encoded.as_bytes())?;
        writer.flush()?;
    }
    Ok(())
}

pub struct IpcClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl IpcClient {
    pub fn connect() -> Result<Self> {
        let stream = TcpStream::connect_timeout(
            &ipc_addr().parse()?,
            Duration::from_millis(600),
        )?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let writer = stream.try_clone()?;
        Ok(Self {
            reader: BufReader::new(stream),
            writer,
        })
    }

    pub fn request(&mut self, req: &IpcRequest) -> Result<IpcResponse> {
        let mut encoded = serde_json::to_string(req)?;
        encoded.push('\n');
        self.writer.write_all(encoded.as_bytes())?;
        self.writer.flush()?;

        let mut line = String::new();
        let n = self.reader.read_line(&mut line)?;
        if n == 0 {
            anyhow::bail!("Daemon closed IPC connection");
        }
        Ok(serde_json::from_str(&line)?)
    }
}
