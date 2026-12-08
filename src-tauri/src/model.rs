//! 领域模型：配置、通道、按键、串口线。
//!
//! 所有结构都以 camelCase 序列化给前端。

use serde::{Deserialize, Serialize};

/// 可从 CH340 读取的调制解调器输入线。
///
/// `Rts` 是**输出线**（Windows 串口 API 无法读取），保留枚举是为了让配置与
/// 前端仍然能表达“用户选择了 RTS”，实际读取时由 [`LineSource::readable`]
/// 判定为不可用，并提示改用 DSR/CTS。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum LineSource {
    Cts,
    Rts,
    Dsr,
    Dcd,
    Ri,
}

impl LineSource {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            LineSource::Cts => "CTS",
            LineSource::Rts => "RTS",
            LineSource::Dsr => "DSR",
            LineSource::Dcd => "DCD",
            LineSource::Ri => "RI",
        }
    }

    /// RTS 是输出线，Windows 无法读取其输入状态。
    pub fn readable(self) -> bool {
        !matches!(self, LineSource::Rts)
    }

    /// 用户选了 RTS 时实际读取的输入线（DSR 是“另一路”握手输入）。
    pub fn effective(self) -> LineSource {
        match self {
            LineSource::Rts => LineSource::Dsr,
            other => other,
        }
    }
}

impl Default for LineSource {
    fn default() -> Self {
        LineSource::Cts
    }
}

/// 一个按键（含虚拟键码与扫描码）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct KeyStroke {
    /// 稳定标识，例如 `KeyA`、`F13`、`ControlLeft`（与浏览器 KeyboardEvent.code 对齐）。
    pub code: String,
    /// 展示名，例如 `A`、`F13`、`Ctrl`。
    pub label: String,
    /// Windows 虚拟键码（VK）。
    pub vk: u16,
    /// 硬件扫描码。
    pub scan: u32,
    /// 是否为扩展键（方向键、Insert、RAlt…）。
    #[serde(default)]
    pub extended: bool,
    /// 是否为修饰键（Ctrl/Alt/Shift/Win）。
    #[serde(default)]
    pub modifier: bool,
}

/// 快捷键触发方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TriggerMode {
    /// 点动：按住时按键保持按下，松开时释放。
    #[default]
    Momentary,
    /// 点开点关：按一次按下（锁存），再按一次释放。
    Toggle,
}

/// 输入通道（当前固定 1 路）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    /// 固定为 1；保留字段是为了兼容旧配置和运行期下标。
    pub id: u8,
    pub enabled: bool,
    /// 触发源（用户视角：CTS 或 RTS）。
    pub source: LineSource,
    /// 由 `source` 推导出的实际读取线，允许用户在高级设置里改写。
    #[serde(default)]
    pub read_line: Option<LineSource>,
    /// 1~3 个键，修饰键在前。
    pub keys: Vec<KeyStroke>,
    pub mode: TriggerMode,
}

impl Channel {
    /// 实际参与读取的输入线。
    ///
    /// `readLine` 显式指定时原样使用（显式写 `rts` 会被判为不可读）；
    /// 未指定时按用户视角的 `source` 推导：`cts → CTS`、`rts → DSR`。
    pub fn effective_line(&self) -> LineSource {
        match self.read_line {
            Some(pin) => pin,
            None => self.source.effective(),
        }
    }

    pub fn hotkey_label(&self) -> String {
        if self.keys.is_empty() {
            "未设置".to_string()
        } else {
            self.keys.iter().map(|k| k.label.as_str()).collect::<Vec<_>>().join(" + ")
        }
    }
}

/// 串口相关设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SerialSettings {
    /// `None` = 自动选择找到的 CH340。
    pub port_name: Option<String>,
    pub auto_connect: bool,
    /// 全局取反：默认 false=有效电平即按下；硬件额外反相时打开。
    pub invert: bool,
    /// 软件防抖时间（毫秒），1..=300。
    pub debounce_ms: u32,
    /// 采样周期（毫秒），1..=20。
    pub poll_interval_ms: u32,
    /// 打开串口用的波特率（读取 CTS 时不影响结果，仅用于打开端口）。
    pub baud_rate: u32,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            port_name: None,
            auto_connect: true,
            invert: false,
            debounce_ms: 15,
            poll_interval_ms: 2,
            baud_rate: 9600,
        }
    }
}

/// 按键事件发送方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SendMode {
    /// 发送虚拟键（兼容普通桌面程序，默认）。
    #[default]
    Vk,
    /// 发送扫描码（部分游戏 / DirectInput 程序需要）。
    Scan,
}

/// 应用级设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// 关闭窗口时隐藏到托盘。
    pub close_to_tray: bool,
    /// 触发时弹 Windows 通知。
    pub notification: bool,
    /// 触发时播放提示音。
    pub sound: bool,
    /// 启动时最小化到托盘。
    pub start_minimized: bool,
    /// 开机自启动（HKCU Run 键，登录后静默进托盘）。
    #[serde(default)]
    pub autostart: bool,
    pub send_mode: SendMode,
    /// 全局暂停（不触发快捷键）。
    pub paused: bool,
    /// 是否已完成首次引导。
    pub setup_completed: bool,
    /// 最近使用的日志条数上限。
    pub log_limit: u8,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            notification: true,
            sound: false,
            start_minimized: false,
            autostart: false,
            send_mode: SendMode::Vk,
            paused: false,
            setup_completed: false,
            log_limit: 80,
        }
    }
}

/// 持久化配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub version: u32,
    pub serial: SerialSettings,
    pub channels: Vec<Channel>,
    pub app: AppSettings,
}

/// 当前版本固定只支持 1 路输入；`channels` 数组保留是为了旧配置能直接反序列化。
pub const MAX_CHANNELS: usize = 1;

pub const CONFIG_VERSION: u32 = 3;

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            serial: SerialSettings::default(),
            channels: vec![Channel {
                id: 1,
                enabled: true,
                source: LineSource::Cts,
                read_line: None,
                keys: Vec::new(),
                mode: TriggerMode::Momentary,
            }],
            app: AppSettings::default(),
        }
    }
}

/// 串口连接状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SerialStatus {
    Disconnected,
    Connecting,
    Online,
    Error,
}

/// 调制解调器线电平快照（串口 API 原始值：true = 该线有效/被拉低）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineBits {
    pub cts: bool,
    pub dsr: bool,
    pub dcd: bool,
    pub ri: bool,
    /// RTS 是输出线，值来自我们自己的设置，不参与触发。
    pub rts: Option<bool>,
}

/// 串口信息（枚举结果）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortInfo {
    pub name: String,
    /// 设备友好名称，例如 “USB-SERIAL CH340 (COM3)”。
    pub friendly_name: Option<String>,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    /// 是否为 CH340 系列（VID 0x1A86）。
    #[serde(default)]
    pub is_ch340: bool,
}

/// 冲突检测结果级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictLevel {
    None,
    Info,
    Warn,
    Error,
}

/// 快捷键冲突 / 可用性报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictReport {
    pub level: ConflictLevel,
    /// 机器可读的类别：`registeredByOther` / `systemReserved` / `duplicate` /
    /// `singleModifier` / `unsupported` / `ok`。
    pub kind: String,
    pub message: String,
}

impl ConflictReport {
    pub fn ok() -> Self {
        Self { level: ConflictLevel::None, kind: "ok".into(), message: "可用".into() }
    }
}
