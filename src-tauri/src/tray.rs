//! 系统托盘：键帽图标、菜单、按下时的视觉/通知提示。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tauri::image::Image;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK;
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

const TRAY_ID: &str = "keybridge-tray";
const TIP_IDLE: &str = "KeyBridge · 待机";
const NORMAL_ICON: &[u8] = include_bytes!("../icons/tray-normal.png");
const PRESSED_ICON: &[u8] = include_bytes!("../icons/tray-pressed.png");

/// 按下提示的“代际”，避免恢复图标时把新的一次按下覆盖掉。
static FLASH_GEN: AtomicU64 = AtomicU64::new(0);

fn normal_image() -> tauri::Result<Image<'static>> {
    Image::from_bytes(NORMAL_ICON)
}

fn pressed_image() -> tauri::Result<Image<'static>> {
    Image::from_bytes(PRESSED_ICON)
}

/// 显示主窗口。
pub fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// 创建托盘图标与菜单。
pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "打开设置", true, None::<&str>)?;
    let pause_item = CheckMenuItem::with_id(app, "pause", "暂停触发", true, false, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 KeyBridge", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &pause_item, &quit_item])?;

    let _tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(normal_image()?)
        .tooltip(TIP_IDLE)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => {
                show_main_window(app);
                let _ = app.emit("tray://action", serde_json::json!({ "action": "show" }));
            }
            "pause" => {
                toggle_pause(app);
            }
            "quit" => {
                let _ = app.emit("tray://action", serde_json::json!({ "action": "quit" }));
                crate::quit_app(app);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// 托盘菜单里切换“暂停触发”。
fn toggle_pause(app: &AppHandle) {
    let Some(shared) = app.try_state::<std::sync::Arc<crate::state::Shared>>() else { return };
    let mut cfg = shared.config();
    cfg.app.paused = !cfg.app.paused;
    let paused = cfg.app.paused;
    shared.set_config(cfg.clone());
    if let Err(err) = crate::config::save(&cfg) {
        shared.log("error", format!("保存暂停状态失败: {err}"));
    }
    shared.update_runtime(|rt| rt.paused = paused);
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(if paused { "KeyBridge · 已暂停" } else { TIP_IDLE }));
    }
    let _ = app.emit("config://changed", serde_json::json!({ "config": cfg }));
    let _ = app.emit("tray://action", serde_json::json!({ "action": if paused { "pause" } else { "resume" } }));
}

/// 串口在线状态变化时更新提示文字。
pub fn set_tray_state(app: &AppHandle, online: bool) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let tip = if online { "KeyBridge · 已连接" } else { "KeyBridge · 未连接" };
        let _ = tray.set_tooltip(Some(tip));
    }
}

/// 触发时：图标闪为“按下”样式 + 更新提示文字 + 可选系统通知。
pub fn notify_trigger(app: &AppHandle, hotkey: &str, action: &str) {
    let action_text = match action {
        "pressed" => "按下",
        "released" => "松开",
        "latched" => "锁定",
        "unlatched" => "解除",
        _ => action,
    };
    let tip = format!("{action_text} {hotkey}");
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(tip.clone()));
    }
    flash(app);

    let Some(shared) = app.try_state::<std::sync::Arc<crate::state::Shared>>() else { return };
    let cfg = shared.config();

    // 提示音：只在“按下”类动作响（松开不响，避免点动模式双响）
    if cfg.app.sound && action != "released" {
        // SAFETY: MessageBeep 只请求系统播放一个提示音，无指针参数、不会失败到崩溃。
        unsafe {
            let _ = MessageBeep(MB_ICONASTERISK);
        }
    }

    // 只在“按下/锁定/解锁”时弹通知；点动松开不打扰
    if cfg.app.notification && action != "released" {
        let body = format!("{hotkey} {action_text}");
        let _ = app
            .notification()
            .builder()
            .title("KeyBridge")
            .body(body)
            .show();
    }
}

/// 图标闪一下“按下”样式，约 450ms 后恢复。
fn flash(app: &AppHandle) {
    let gen = FLASH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Ok(img) = pressed_image() {
            let _ = tray.set_icon(Some(img));
        }
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(450));
        // 如果期间有新的一次按下，让新的那次负责恢复
        if FLASH_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        let app = app2;
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            if let Ok(img) = normal_image() {
                let _ = tray.set_icon(Some(img));
            }
            let shared = app.try_state::<std::sync::Arc<crate::state::Shared>>();
            if let Some(shared) = shared {
                let rt = shared.runtime();
                let tip = match rt.serial_status {
                    crate::model::SerialStatus::Online => "KeyBridge · 已连接",
                    _ => TIP_IDLE,
                };
                let _ = tray.set_tooltip(Some(tip));
            }
        }
    });
}
