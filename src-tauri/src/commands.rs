//! Tauri 命令层：前端通过 `invoke` 调用，全部返回 JSON（camelCase）。

use std::sync::mpsc::Sender;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::engine::{refresh_channel_readability, EngineCmd};
use crate::model::{ConflictLevel, ConflictReport, Config, KeyStroke, PortInfo};
use crate::state::{RuntimeSnapshot, Shared};

/// 应用上下文（Tauri 托管状态）。
pub struct AppCtx {
    pub shared: Arc<Shared>,
    pub engine: Sender<EngineCmd>,
}

#[derive(Serialize)]
pub struct StatePayload {
    pub config: Config,
    pub runtime: RuntimeSnapshot,
}

fn payload(ctx: &AppCtx) -> StatePayload {
    StatePayload { config: ctx.shared.config(), runtime: ctx.shared.runtime() }
}

/// 拉取完整状态（启动/刷新）。
#[tauri::command]
pub fn get_state(ctx: State<'_, AppCtx>) -> StatePayload {
    payload(&ctx)
}

/// 保存配置：校验 → 落盘 → 应用到引擎。
#[tauri::command]
pub fn save_config(ctx: State<'_, AppCtx>, config: Config) -> Result<StatePayload, String> {
    let mut cfg = config;
    crate::config::sanitize(&mut cfg);
    crate::config::save(&cfg)?;
    ctx.shared.set_config(cfg.clone());

    // 开机自启：跟随配置即时生效
    match crate::autostart::apply(cfg.app.autostart) {
        Ok(()) => ctx.shared.log(
            "info",
            if cfg.app.autostart {
                "开机自启动：已开启（登录后静默进托盘）"
            } else {
                "开机自启动：已关闭"
            },
        ),
        Err(err) => ctx.shared.log("error", format!("设置开机自启动失败：{err}")),
    }

    refresh_channel_readability(&ctx.shared, &cfg);
    let _ = ctx.engine.send(EngineCmd::SetConfig(cfg.clone()));
    let _ = ctx.shared.app.emit("config://changed", serde_json::json!({ "config": cfg }));
    Ok(payload(&ctx))
}

/// 枚举串口。
#[tauri::command]
pub fn list_ports() -> Vec<PortInfo> {
    crate::serial::list_ports()
}

/// 连接串口（不阻塞；结果通过 runtime 事件推送）。
#[tauri::command]
pub fn connect(ctx: State<'_, AppCtx>, port: Option<String>) -> RuntimeSnapshot {
    let _ = ctx.engine.send(EngineCmd::Connect(port));
    ctx.shared.update_runtime(|rt| {
        rt.serial_status = crate::model::SerialStatus::Connecting;
        rt.error = None;
    });
    ctx.shared.runtime()
}

/// 断开串口。
#[tauri::command]
pub fn disconnect(ctx: State<'_, AppCtx>) -> RuntimeSnapshot {
    let _ = ctx.engine.send(EngineCmd::Disconnect);
    ctx.shared.runtime()
}

/// 快捷键冲突探测（录制弹窗即时校验时调用）。
#[tauri::command]
pub fn probe_hotkey(
    ctx: State<'_, AppCtx>,
    keys: Vec<KeyStroke>,
    channel_id: Option<u8>,
) -> ConflictReport {
    if keys.is_empty() {
        return ConflictReport {
            level: ConflictLevel::Info,
            kind: "unsupported".into(),
            message: "还没有按下任何键".into(),
        };
    }
    // 1) 应用内重复
    let cfg = ctx.shared.config();
    for ch in cfg.channels.iter() {
        if Some(ch.id) == channel_id {
            continue;
        }
        if ch.keys == keys {
            return ConflictReport {
                level: ConflictLevel::Error,
                kind: "duplicate".into(),
                message: "与已绑定的快捷键完全相同".to_string(),
            };
        }
    }
    // 2) 系统保留 + 全局热键占用探测
    crate::conflict::probe(&keys)
}

/// 暂停/恢复触发。
#[tauri::command]
pub fn set_paused(ctx: State<'_, AppCtx>, paused: bool) -> Result<RuntimeSnapshot, String> {
    let mut cfg = ctx.shared.config();
    cfg.app.paused = paused;
    crate::config::save(&cfg)?;
    ctx.shared.set_config(cfg.clone());
    ctx.shared.update_runtime(|rt| rt.paused = paused);
    let _ = ctx.engine.send(EngineCmd::SetConfig(cfg));
    Ok(ctx.shared.runtime())
}

/// 调试：模拟某路稳定按下。
#[tauri::command]
pub fn simulate_press(ctx: State<'_, AppCtx>, channel_id: u8) -> RuntimeSnapshot {
    let _ = ctx.engine.send(EngineCmd::Simulate(channel_id, true));
    wait_for_engine();
    ctx.shared.runtime()
}

/// 调试：模拟某路稳定松开。
#[tauri::command]
pub fn simulate_release(ctx: State<'_, AppCtx>, channel_id: u8) -> RuntimeSnapshot {
    let _ = ctx.engine.send(EngineCmd::Simulate(channel_id, false));
    wait_for_engine();
    ctx.shared.runtime()
}

fn wait_for_engine() {
    std::thread::sleep(std::time::Duration::from_millis(35));
}

/// 按键目录（前端录制时按 KeyboardEvent.code 匹配）。
#[tauri::command]
pub fn get_key_catalog() -> Vec<KeyStroke> {
    crate::keys::catalog()
}

/// 最近日志。
#[tauri::command]
pub fn get_logs(ctx: State<'_, AppCtx>) -> Vec<crate::state::LogEntry> {
    ctx.shared.logs()
}

#[tauri::command]
pub fn clear_logs(ctx: State<'_, AppCtx>) {
    ctx.shared.clear_logs();
}

/// 隐藏主窗口到托盘。
#[tauri::command]
pub fn hide_window(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
}

/// 显示主窗口（前端也可能需要）。
#[tauri::command]
pub fn show_window(app: AppHandle) {
    crate::tray::show_main_window(&app);
}

/// 以管理员身份重新启动（会弹 UAC；提权后重启会带上 --force-new-instance）。
#[tauri::command]
pub fn restart_as_admin(app: AppHandle) -> Result<(), String> {
    crate::elevation::restart_as_admin("--force-new-instance")?;
    crate::quit_app(&app);
    Ok(())
}

/// 退出程序：先让引擎释放按键，再退出。
#[tauri::command]
pub fn quit_app_cmd(app: AppHandle) {
    crate::quit_app(&app);
}
