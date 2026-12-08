//! 采集引擎：单线程完成 采样 → 取反 → 防抖 → 触发。
//!
//! 线程模型见 docs/ARCH.md §2。命令通过 mpsc 投递，线程每 tick 非阻塞排空。

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::Emitter;

use crate::debounce::{Debouncer, Edge};
use crate::keys::KeySender;
use crate::model::{Channel, Config, LineBits, LineSource, SerialStatus, TriggerMode, MAX_CHANNELS};
use crate::serial::{list_ports, SerialHandle};
use crate::state::{now_ms, ChannelRuntime, Shared};

/// 投递给引擎线程的命令。
pub enum EngineCmd {
    /// 配置已保存，需要重新加载。
    SetConfig(Config),
    /// 显式连接（None = 按配置/自动发现）。
    Connect(Option<String>),
    /// 断开串口。
    Disconnect,
    /// 调试：模拟某一路稳定按下/松开。
    Simulate(u8, bool),
    /// 退出前清理。
    Shutdown,
}

/// 启动引擎线程。
pub fn spawn(shared: Arc<Shared>) -> Sender<EngineCmd> {
    let (tx, rx) = std::sync::mpsc::channel();
    let shared2 = shared.clone();
    let builder = thread::Builder::new().name("keybridge-engine".into());
    if let Err(err) = builder.spawn(move || {
        let mut engine = Engine::new(shared2);
        engine.run(rx);
    }) {
        shared.log("error", format!("启动采集线程失败: {err}"));
    }
    tx
}

struct Engine {
    shared: Arc<Shared>,
    port: Option<SerialHandle>,
    debouncers: [Option<Debouncer>; MAX_CHANNELS],
    sender: KeySender,
    /// 点开点关是否处于锁存状态。
    latched: [bool; MAX_CHANNELS],
    /// 上一次的原始电平（取反后），用于判断是否需要推送 signal 事件。
    last_raw: [Option<bool>; MAX_CHANNELS],
    /// 是否希望保持连接（用户主动断开后为 false）。
    want_connected: bool,
    /// 上次尝试连接的时间。
    last_attempt: Option<Instant>,
    /// 上次连接失败原因（避免日志刷屏）。
    last_error: Option<String>,
}

impl Engine {
    fn new(shared: Arc<Shared>) -> Self {
        let cfg = shared.config();
        let mut engine = Self {
            shared,
            port: None,
            debouncers: std::array::from_fn(|_| None),
            sender: KeySender::new(cfg.app.send_mode),
            latched: [false; MAX_CHANNELS],
            last_raw: std::array::from_fn(|_| None),
            want_connected: cfg.serial.auto_connect,
            last_attempt: None,
            last_error: None,
        };
        engine.reset_channel_runtime(&cfg);
        engine.shared.log("info", format!("启动配置：{}", summarize_channels(&cfg)));
        engine
    }

    fn run(&mut self, rx: Receiver<EngineCmd>) {
        loop {
            let cfg = self.shared.config();
            let tick = Duration::from_millis(cfg.serial.poll_interval_ms.clamp(1, 20) as u64);

            // 1. 排空命令
            loop {
                match rx.try_recv() {
                    Ok(cmd) => {
                        if self.handle_cmd(cmd) {
                            // Shutdown
                            self.shutdown();
                            return;
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.shutdown();
                        return;
                    }
                }
            }

            let started = Instant::now();
            // 2. 保持连接
            if self.port.is_none() && self.want_connected {
                self.try_connect(&cfg);
            }

            // 3. 采样
            if self.port.is_some() {
                self.sample(&cfg);
            }

            // 4. 睡眠到下一个 tick，同时等待命令
            let elapsed = started.elapsed();
            let remain = tick.saturating_sub(elapsed);
            if remain.is_zero() {
                std::hint::spin_loop();
                continue;
            }
            match rx.recv_timeout(remain) {
                Ok(cmd) => {
                    if self.handle_cmd(cmd) {
                        self.shutdown();
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.shutdown();
                    return;
                }
            }
        }
    }

    /// 返回 true 表示需要退出线程。
    fn handle_cmd(&mut self, cmd: EngineCmd) -> bool {
        match cmd {
            EngineCmd::SetConfig(cfg) => {
                self.apply_config(cfg);
                false
            }
            EngineCmd::Connect(port) => {
                self.want_connected = true;
                self.port = None;
                self.last_attempt = None;
                if let Some(name) = port {
                    // 用户显式指定的端口记到运行时，连接由 try_connect 完成
                    let mut cfg = self.shared.config();
                    cfg.serial.port_name = Some(name);
                    self.shared.set_config(cfg);
                }
                false
            }
            EngineCmd::Disconnect => {
                self.want_connected = false;
                self.close_port("用户断开连接");
                self.shared.update_runtime(|rt| {
                    rt.serial_status = SerialStatus::Disconnected;
                    rt.error = None;
                    rt.lines = LineBits::default();
                    for ch in rt.channels.iter_mut() {
                        ch.raw = None;
                        ch.stable = None;
                        ch.readable = true;
                        ch.last_error = None;
                    }
                });
                false
            }
            EngineCmd::Simulate(channel_id, level) => {
                self.simulate(channel_id, level);
                false
            }
            EngineCmd::Shutdown => true,
        }
    }

    fn apply_config(&mut self, cfg: Config) {
        // 安全：改配置时先释放所有按键，避免卡键
        self.sender.release_all();
        self.latched = [false; MAX_CHANNELS];
        let mode = cfg.app.send_mode;
        self.sender.set_mode(mode);
        self.want_connected = self.want_connected || cfg.serial.auto_connect;

        // 防抖参数或读取线变化后，用当前电平重置，避免误触发
        if let Some(port) = self.port.as_mut() {
            if let Ok(lines) = port.read_lines() {
                let now = Instant::now();
                for (i, ch) in cfg.channels.iter().take(MAX_CHANNELS).enumerate() {
                    if let Some(level) = read_channel_line(ch, &lines) {
                        let raw = logical_pressed(level, cfg.serial.invert);
                        self.debouncers[i] = Some(Debouncer::new(raw, now));
                        self.last_raw[i] = Some(raw);
                        self.update_channel_runtime(i, raw, raw, false, None);
                    }
                }
            }
        }
        self.shared.update_runtime(|rt| rt.paused = cfg.app.paused);
        self.shared.emit_runtime();
        self.shared.log(
            "info",
            format!(
                "已应用配置：{}；防抖 {}ms；取反 {}",
                summarize_channels(&cfg),
                cfg.serial.debounce_ms,
                if cfg.serial.invert { "开" } else { "关" }
            ),
        );
    }

    fn shutdown(&mut self) {
        self.sender.release_all();
        self.close_port("程序退出");
        self.want_connected = false;
    }

    fn close_port(&mut self, reason: &str) {
        if let Some(port) = self.port.take() {
            self.shared.log("info", format!("串口 {} 已关闭（{reason}）", port.name()));
        }
        self.debouncers = std::array::from_fn(|_| None);
        self.last_raw = std::array::from_fn(|_| None);
        self.latched = [false; MAX_CHANNELS];
    }

    fn try_connect(&mut self, cfg: &Config) {
        let now = Instant::now();
        if let Some(last) = self.last_attempt {
            if now.duration_since(last) < Duration::from_millis(1000) {
                return;
            }
        }
        self.last_attempt = Some(now);

        let ports = list_ports();
        let target = resolve_port(cfg, &ports);
        let Some(name) = target else {
            self.shared.update_runtime(|rt| {
                rt.serial_status = SerialStatus::Disconnected;
                rt.error = Some("未找到可用的串口设备（请确认 CH340 已插入）".into());
                rt.port_name = None;
            });
            return;
        };

        self.shared.update_runtime(|rt| {
            rt.serial_status = SerialStatus::Connecting;
            rt.port_name = Some(name.clone());
            rt.error = None;
        });

        match SerialHandle::open(&name, cfg.serial.baud_rate) {
            Ok(port) => {
                self.shared.log("info", format!("已连接串口 {name}"));
                self.last_error = None;
                self.port = Some(port);
                // 用当前电平初始化防抖器，保证插上时不误触发
                let now = Instant::now();
                let lines = self
                    .port
                    .as_mut()
                    .and_then(|p| p.read_lines().ok())
                    .unwrap_or_default();
                for (i, ch) in cfg.channels.iter().take(MAX_CHANNELS).enumerate() {
                    let raw = read_channel_line(ch, &lines)
                        .map(|level| logical_pressed(level, cfg.serial.invert))
                        .unwrap_or(false);
                    self.debouncers[i] = Some(Debouncer::new(raw, now));
                    self.last_raw[i] = read_channel_line(ch, &lines)
                        .map(|level| logical_pressed(level, cfg.serial.invert));
                }
                self.shared.update_runtime(|rt| {
                    rt.serial_status = SerialStatus::Online;
                    rt.error = None;
                    rt.lines = lines;
                    for (i, ch) in cfg.channels.iter().take(MAX_CHANNELS).enumerate() {
                        let rt_ch = &mut rt.channels[i];
                        rt_ch.readable = ch.effective_line().readable();
                        rt_ch.raw = read_channel_line(ch, &lines)
                            .map(|level| logical_pressed(level, cfg.serial.invert));
                        rt_ch.stable = rt_ch.raw;
                        rt_ch.latched = false;
                        rt_ch.last_error = if rt_ch.readable {
                            None
                        } else {
                            Some("当前触发线不可读（RTS 是输出线），请改用 CTS/DSR".into())
                        };
                    }
                });
                crate::tray::set_tray_state(&self.shared.app, true);
            }
            Err(err) => {
                let msg = format!("打开串口 {name} 失败: {err}");
                if self.last_error.as_deref() != Some(msg.as_str()) {
                    self.shared.log("error", msg.clone());
                    self.last_error = Some(msg.clone());
                }
                self.shared.update_runtime(|rt| {
                    rt.serial_status = SerialStatus::Error;
                    rt.error = Some(msg.clone());
                    rt.port_name = Some(name.clone());
                });
            }
        }
    }

    fn sample(&mut self, cfg: &Config) {
        let Some(port) = self.port.as_mut() else { return };
        let lines = match port.read_lines() {
            Ok(l) => l,
            Err(err) => {
                let msg = format!("读取串口失败: {err}（将自动重连）");
                self.shared.log("warn", msg.clone());
                self.close_port("串口读取失败");
                self.shared.update_runtime(|rt| {
                    rt.serial_status = SerialStatus::Error;
                    rt.error = Some(msg);
                    rt.lines = LineBits::default();
                });
                crate::tray::set_tray_state(&self.shared.app, false);
                return;
            }
        };

        // 线电平变化时更新运行期快照
        let prev_lines = self.shared.runtime().lines;
        if prev_lines != lines {
            self.shared.update_runtime(|rt| rt.lines = lines);
        }

        let now = Instant::now();
        let paused = cfg.app.paused;
        for (i, ch) in cfg.channels.iter().take(MAX_CHANNELS).enumerate() {
            let readable = ch.effective_line().readable();
            let raw = read_channel_line(ch, &lines)
                .map(|level| logical_pressed(level, cfg.serial.invert));
            if self.last_raw[i] != raw {
                self.last_raw[i] = raw;
                let ch_id = (i + 1) as u8;
                let stable = self.shared.runtime().channels[i].stable;
                let _ = self.shared.app.emit(
                    "signal://changed",
                    SignalEvent { channel_id: ch_id, raw, stable, readable, at: now_ms() },
                );
            }
            let Some(raw_level) = raw else {
                if self.shared.runtime().channels[i].readable {
                    self.shared.update_runtime(|rt| {
                        let c = &mut rt.channels[i];
                        c.readable = false;
                        c.raw = None;
                        c.stable = None;
                        c.last_error =
                            Some("RTS 是输出线，Windows 无法读取；请改用 CTS/DSR".into());
                    });
                }
                continue;
            };
            if !self.shared.runtime().channels[i].readable {
                self.shared.update_runtime(|rt| {
                    let c = &mut rt.channels[i];
                    c.readable = true;
                    c.last_error = None;
                });
            }

            let debounce_ms = cfg.serial.debounce_ms.clamp(1, 300);
            if self.debouncers[i].is_none() {
                self.debouncers[i] = Some(Debouncer::new(raw_level, now));
                continue;
            }
            let edge = self.debouncers[i]
                .as_mut()
                .and_then(|d| d.update(raw_level, debounce_ms, now));
            if let Some(edge) = edge {
                let stable = matches!(edge, Edge::Pressed);
                self.shared.update_runtime(|rt| {
                    let c = &mut rt.channels[i];
                    c.stable = Some(stable);
                });
                if paused || !ch.enabled {
                    continue;
                }
                self.on_edge(ch, i, edge);
            }
        }
    }

    /// 已接受的电平边沿：真正发送按键。
    fn on_edge(&mut self, ch: &Channel, index: usize, edge: Edge) {
        if ch.keys.is_empty() {
            return;
        }
        let ch_id = (index + 1) as u8;
        let label = ch.hotkey_label();
        let mode = ch.mode;
        let action: &'static str;
        let pressed = matches!(edge, Edge::Pressed);

        match (mode, pressed) {
            (TriggerMode::Momentary, true) => {
                action = "pressed";
                if let Err(err) = self.sender.press(&ch.keys) {
                    self.shared.log("error", format!("发送快捷键失败: {err}"));
                    return;
                }
            }
            (TriggerMode::Momentary, false) => {
                action = "released";
                if let Err(err) = self.sender.release(&ch.keys) {
                    self.shared.log("error", format!("释放快捷键失败: {err}"));
                    return;
                }
            }
            (TriggerMode::Toggle, true) => {
                if !self.latched[index] {
                    if let Err(err) = self.sender.press(&ch.keys) {
                        self.shared.log("error", format!("发送快捷键失败: {err}"));
                        return;
                    }
                    self.latched[index] = true;
                    action = "latched";
                } else {
                    if let Err(err) = self.sender.release(&ch.keys) {
                        self.shared.log("error", format!("释放快捷键失败: {err}"));
                        return;
                    }
                    self.latched[index] = false;
                    action = "unlatched";
                }
            }
            (TriggerMode::Toggle, false) => return,
        }

        let at = now_ms();
        self.shared.update_runtime(|rt| {
            let c = &mut rt.channels[index];
            c.latched = self.latched[index];
            c.last_trigger_at = Some(at);
        });
        let _ = self.shared.app.emit(
            "trigger://fired",
            TriggerEvent {
                channel_id: ch_id,
                action,
                hotkey_label: label.clone(),
                mode,
                at,
            },
        );
        let mode_text = match mode {
            TriggerMode::Momentary => "点动",
            TriggerMode::Toggle => "点开点关",
        };
        let action_text = match action {
            "pressed" => "按下",
            "released" => "松开",
            "latched" => "锁定",
            "unlatched" => "解除",
            _ => action,
        };
        self.shared.log("trigger", format!("{mode_text} {action_text}：{label}"));
        crate::tray::notify_trigger(&self.shared.app, &label, action);
    }

    fn simulate(&mut self, channel_id: u8, level: bool) {
        let cfg = self.shared.config();
        let index = (channel_id.saturating_sub(1)) as usize;
        let Some(ch) = cfg.channels.get(index).cloned() else { return };
        if cfg.app.paused {
            self.shared.log("warn", "已暂停触发，模拟按下不会发送按键");
            return;
        }
        if !ch.enabled {
            self.shared.log("warn", "已停用，模拟按下不会发送按键");
            return;
        }
        self.shared.update_runtime(|rt| rt.simulated = true);
        if ch.keys.is_empty() {
            self.shared.log("warn", "还没有设置快捷键，模拟无效");
            return;
        }
        // 模拟时不经过防抖，直接触发
        let edge = if level { Edge::Pressed } else { Edge::Released };
        self.on_edge(&ch, index, edge);
    }

    /// 按配置初始化通道运行期字段（启动/改配置时）。
    fn reset_channel_runtime(&mut self, cfg: &Config) {
        self.shared.update_runtime(|rt| {
            rt.paused = cfg.app.paused;
            ensure_channels(rt, cfg.channels.len());
            for (i, ch) in cfg.channels.iter().take(MAX_CHANNELS).enumerate() {
                let readable = ch.effective_line().readable();
                let c = &mut rt.channels[i];
                c.readable = readable;
                c.latched = false;
                c.last_error = if readable {
                    None
                } else {
                    Some("RTS 是输出线，Windows 无法读取；请改用 CTS/DSR".into())
                };
            }
        });
    }

    fn update_channel_runtime(
        &mut self,
        index: usize,
        raw: bool,
        stable: bool,
        _latched: bool,
        _error: Option<String>,
    ) {
        let st = Some(stable);
        self.shared.update_runtime(|rt| {
            let c = &mut rt.channels[index];
            c.raw = Some(raw);
            c.stable = st;
        });
    }
}

/// 把当前快捷键绑定压缩成一行日志，方便用户确认“这次保存到底生效了什么”。
fn summarize_channels(cfg: &Config) -> String {
    cfg.channels
        .iter()
        .map(|c| {
            let keys = if c.keys.is_empty() {
                "未设置".to_string()
            } else {
                c.hotkey_label()
            };
            let mode = match c.mode {
                TriggerMode::Momentary => "点动",
                TriggerMode::Toggle => "点开点关",
            };
            format!("{keys}（{mode}）")
        })
        .collect::<Vec<_>>()
        .join("，")
}

fn read_channel_line(ch: &Channel, lines: &LineBits) -> Option<bool> {
    match ch.effective_line() {
        LineSource::Cts => Some(lines.cts),
        LineSource::Dsr => Some(lines.dsr),
        LineSource::Dcd => Some(lines.dcd),
        LineSource::Ri => Some(lines.ri),
        LineSource::Rts => None,
    }
}

/// 串口线状态 → 逻辑“按下”状态。
///
/// Windows 串口 API 返回的是握手线“是否有效（asserted）”：CTS#/DSR# 是低有效输入，
/// `level == true` 就代表引脚被拉低、按键按下。所以默认（`invert == false`）直接把
/// 该值当作“按下”；只有硬件额外加了 NPN/光耦反相（按下时引脚反而为高）时，才需要
/// 打开界面上的“信号取反”。
pub fn logical_pressed(level: bool, invert: bool) -> bool {
    if invert {
        !level
    } else {
        level
    }
}

fn resolve_port(cfg: &Config, ports: &[crate::model::PortInfo]) -> Option<String> {
    if let Some(name) = cfg.serial.port_name.as_ref() {
        if ports.iter().any(|p| &p.name == name) || ports.is_empty() {
            return Some(name.clone());
        }
    }
    if let Some(ch340) = ports.iter().find(|p| p.is_ch340) {
        return Some(ch340.name.clone());
    }
    if ports.len() == 1 {
        return Some(ports[0].name.clone());
    }
    None
}

#[derive(Clone, Serialize)]
struct SignalEvent {
    #[serde(rename = "channelId")]
    channel_id: u8,
    raw: Option<bool>,
    stable: Option<bool>,
    readable: bool,
    at: u64,
}

#[derive(Clone, Serialize)]
struct TriggerEvent {
    #[serde(rename = "channelId")]
    channel_id: u8,
    action: &'static str,
    #[serde(rename = "hotkeyLabel")]
    hotkey_label: String,
    mode: TriggerMode,
    at: u64,
}

/// 供命令层复用：把当前通道状态刷进运行期快照。
pub fn refresh_channel_readability(shared: &Shared, cfg: &Config) {
    shared.update_runtime(|rt| {
        for (i, ch) in cfg.channels.iter().take(MAX_CHANNELS).enumerate() {
            let readable = ch.effective_line().readable();
            rt.channels[i].readable = readable;
            if !readable {
                rt.channels[i].last_error =
                    Some("RTS 是输出线，Windows 无法读取；请改用 CTS/DSR".into());
            } else if rt.channels[i].last_error.as_deref()
                == Some("RTS 是输出线，Windows 无法读取；请改用 CTS/DSR")
            {
                rt.channels[i].last_error = None;
            }
        }
    });
}

/// 让运行期快照里的通道 id 与配置一致（新增/减少通道时兜底）。
pub fn ensure_channels(rt: &mut crate::state::RuntimeSnapshot, count: usize) {
    while rt.channels.len() < count {
        let id = (rt.channels.len() + 1) as u8;
        rt.channels.push(ChannelRuntime::new(id));
    }
    rt.channels.truncate(count.min(MAX_CHANNELS).max(1));
}
