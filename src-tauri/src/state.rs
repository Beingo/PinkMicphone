//! 共享状态：配置、运行期快照、日志。
//!
//! 所有字段都用 `Mutex` 保护，engine 线程与 Tauri 命令线程共同访问。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::model::{Config, LineBits, SerialStatus};

/// 单路通道的运行期状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelRuntime {
    pub id: u8,
    /// 当前触发的读取线是否可用（RTS 输出线 / 不可读时 false）。
    pub readable: bool,
    /// 当前原始按下状态（未防抖）；不可读时为 null。
    pub raw: Option<bool>,
    /// 防抖后的稳定按下状态。
    pub stable: Option<bool>,
    /// 点开点关的锁存状态。
    pub latched: bool,
    /// 最近一次被接受的触发时间（Unix 毫秒）。
    pub last_trigger_at: Option<u64>,
    pub last_error: Option<String>,
}

impl ChannelRuntime {
    pub fn new(id: u8) -> Self {
        Self {
            id,
            readable: true,
            raw: None,
            stable: None,
            latched: false,
            last_trigger_at: None,
            last_error: None,
        }
    }
}

/// 运行期快照（发给前端）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSnapshot {
    pub serial_status: SerialStatus,
    pub port_name: Option<String>,
    pub error: Option<String>,
    pub lines: LineBits,
    pub channels: Vec<ChannelRuntime>,
    pub paused: bool,
    pub simulated: bool,
    pub config_path: String,
    pub version: String,
    /// 当前进程是否以管理员身份运行（决定能否向提权程序注入按键）。
    pub elevated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// Unix 毫秒。
    pub at: u64,
    /// `info` | `warn` | `error` | `trigger`
    pub level: String,
    pub text: String,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 全局共享状态。
pub struct Shared {
    pub app: AppHandle,
    pub config: Mutex<Config>,
    pub runtime: Mutex<RuntimeSnapshot>,
    pub logs: Mutex<VecDeque<LogEntry>>,
}

impl Shared {
    pub fn new(app: AppHandle, config: Config) -> Arc<Self> {
        let log_limit = config.app.log_limit as usize;
        let runtime = RuntimeSnapshot {
            serial_status: SerialStatus::Disconnected,
            port_name: config.serial.port_name.clone(),
            error: None,
            lines: LineBits::default(),
            channels: vec![ChannelRuntime::new(1)],
            paused: config.app.paused,
            simulated: false,
            config_path: crate::config::config_path().display().to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            elevated: crate::elevation::is_elevated(),
        };
        Arc::new(Self {
            app,
            config: Mutex::new(config),
            runtime: Mutex::new(runtime),
            logs: Mutex::new(VecDeque::with_capacity(log_limit.max(16))),
        })
    }

    pub fn config(&self) -> Config {
        self.config.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn set_config(&self, cfg: Config) {
        if let Ok(mut guard) = self.config.lock() {
            *guard = cfg;
        }
    }

    pub fn runtime(&self) -> RuntimeSnapshot {
        self.runtime
            .lock()
            .map(|r| r.clone())
            .unwrap_or_else(|_| RuntimeSnapshot {
                serial_status: SerialStatus::Disconnected,
                port_name: None,
                error: Some("运行状态锁中毒".into()),
                lines: LineBits::default(),
                channels: vec![ChannelRuntime::new(1)],
                paused: false,
                simulated: false,
                config_path: String::new(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                elevated: crate::elevation::is_elevated(),
            })
    }

    /// 修改运行期快照并广播。
    pub fn update_runtime(&self, f: impl FnOnce(&mut RuntimeSnapshot)) -> RuntimeSnapshot {
        let snap = {
            let mut guard = match self.runtime.lock() {
                Ok(g) => g,
                Err(poison) => poison.into_inner(),
            };
            f(&mut guard);
            guard.clone()
        };
        let _ = self.app.emit("runtime://changed", RuntimeEvent { runtime: snap.clone() });
        snap
    }

    /// 广播运行期快照（不修改）。
    pub fn emit_runtime(&self) {
        let snap = self.runtime();
        let _ = self.app.emit("runtime://changed", RuntimeEvent { runtime: snap });
    }

    pub fn log(&self, level: &str, text: impl Into<String>) {
        let entry = LogEntry { at: now_ms(), level: level.to_string(), text: text.into() };
        let limit = self.config().app.log_limit as usize;
        if let Ok(mut logs) = self.logs.lock() {
            logs.push_back(entry.clone());
            while logs.len() > limit.max(16) {
                logs.pop_front();
            }
        }
        let _ = self.app.emit("log://entry", LogEvent { entry });
    }

    pub fn clear_logs(&self) {
        if let Ok(mut logs) = self.logs.lock() {
            logs.clear();
        }
    }

    pub fn logs(&self) -> Vec<LogEntry> {
        self.logs.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default()
    }
}

#[derive(Clone, Serialize)]
struct RuntimeEvent {
    runtime: RuntimeSnapshot,
}

#[derive(Clone, Serialize)]
struct LogEvent {
    entry: LogEntry,
}
