#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! KeyBridge：CH340 麦克风按键 → Windows 快捷键桥。
//!
//! 支持 `--selftest`（纯逻辑自检，打印 PASS/FAIL）与 `--send-test`（发送一次
//! Ctrl+Shift+M 用于验证 SendInput 链路）。

mod autostart;
mod commands;
mod config;
mod elevation;
mod conflict;
mod debounce;
mod engine;
mod keys;
mod model;
mod serial;
mod state;
mod tray;

use std::time::Duration;

use tauri::{Manager, WindowEvent};

use crate::state::Shared;

/// 退出程序：先让引擎释放所有按下的键，避免“卡键”。
pub fn quit_app(app: &tauri::AppHandle) {
    if let Some(ctx) = app.try_state::<commands::AppCtx>() {
        let _ = ctx.engine.send(engine::EngineCmd::Shutdown);
        // 给引擎线程一点时间释放按键
        std::thread::sleep(Duration::from_millis(150));
    }
    app.exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--selftest") {
        let code = selftest::run();
        std::process::exit(code);
    }
    if args.iter().any(|a| a == "--list-ports") {
        list_ports_cli();
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--monitor") {
        let port = args.get(pos + 1).filter(|a| !a.starts_with("--")).cloned();
        let seconds: u64 = args
            .iter()
            .position(|a| a == "--seconds")
            .and_then(|p| args.get(p + 1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(15);
        monitor_cli(port, seconds);
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--send-test") {
        let code = args.get(pos + 1).filter(|a| !a.starts_with("--")).cloned();
        let channel = args
            .iter()
            .position(|a| a == "--channel")
            .and_then(|p| args.get(p + 1))
            .and_then(|s| s.parse::<u8>().ok());
        send_test(code.as_deref(), channel);
        return;
    }

    // 单实例：已有实例在运行时把它的窗口拉到前台，然后退出。
    // “以管理员身份重启”时旧进程可能还没退干净，新进程带 --force-new-instance 跳过检查。
    let force_new = args.iter().any(|a| a == "--force-new-instance");
    if !force_new && !single_instance::acquire() {
        return;
    }

    let cli_minimized = args.iter().any(|a| a == "--minimized");

    let mut cfg = config::load();
    config::sanitize(&mut cfg);
    let start_minimized = cfg.app.start_minimized || cli_minimized;

    let result = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            let shared = Shared::new(handle.clone(), cfg.clone());
            let engine_tx = engine::spawn(shared.clone());
            // tray.rs / 托盘菜单通过 `try_state::<Arc<Shared>>()` 读取配置，必须单独托管一份
            app.manage(shared.clone());
            app.manage(commands::AppCtx { shared: shared.clone(), engine: engine_tx });
            tray::build(&handle)?;

            if let Some(win) = app.get_webview_window("main") {
                let h = handle.clone();
                win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        let close_to_tray = h
                            .try_state::<commands::AppCtx>()
                            .map(|ctx| ctx.shared.config().app.close_to_tray)
                            .unwrap_or(true);
                        if close_to_tray {
                            api.prevent_close();
                            if let Some(w) = h.get_webview_window("main") {
                                let _ = w.hide();
                            }
                        } else {
                            crate::quit_app(&h);
                        }
                    }
                });
                if start_minimized {
                    let _ = win.hide();
                } else {
                    // 窗口在 tauri.conf.json 里默认 visible=false，这里显式显示，避免 --minimized 时闪一下
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }

            // 开机自启自愈：配置为准（开着确保条目正确，关着清掉残留）
            match autostart::apply(cfg.app.autostart) {
                Ok(()) => shared.log(
                    "info",
                    if cfg.app.autostart {
                        "开机自启动：已启用（登录后静默进托盘）"
                    } else {
                        "开机自启动：未启用"
                    },
                ),
                Err(err) => shared.log("warn", format!("开机自启动同步失败：{err}")),
            }

            if cfg.serial.auto_connect {
                if let Some(ctx) = app.try_state::<commands::AppCtx>() {
                    let _ = ctx.engine.send(engine::EngineCmd::Connect(cfg.serial.port_name.clone()));
                }
            }
            shared.log("info", "KeyBridge 已启动");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::save_config,
            commands::list_ports,
            commands::connect,
            commands::disconnect,
            commands::probe_hotkey,
            commands::set_paused,
            commands::simulate_press,
            commands::simulate_release,
            commands::get_key_catalog,
            commands::get_logs,
            commands::clear_logs,
            commands::hide_window,
            commands::show_window,
            commands::quit_app_cmd,
            commands::restart_as_admin,
        ])
        .run(tauri::generate_context!());

    if let Err(err) = result {
        panic!("KeyBridge 启动失败: {err}");
    }
}

/// 列出串口（含 CH340 标记），便于接线排查。
fn list_ports_cli() {
    let ports = serial::list_ports();
    if ports.is_empty() {
        println!("未发现串口设备");
        return;
    }
    for p in ports {
        let vid = p.vid.map(|v| format!("VID_{v:04X}")).unwrap_or_default();
        let pid = p.pid.map(|v| format!("PID_{v:04X}")).unwrap_or_default();
        println!(
            "{:<6} {:<10} {:<30} {} {}",
            p.name,
            if p.is_ch340 { "CH340" } else { "" },
            p.friendly_name.clone().unwrap_or_default(),
            vid,
            pid
        );
    }
}

/// 命令行监视调制解调器线（不启动 GUI），用于确认按键接法与极性。
fn monitor_cli(port: Option<String>, seconds: u64) {
    use crate::model::LineBits;

    let ports = serial::list_ports();
    let name = port
        .or_else(|| ports.iter().find(|p| p.is_ch340).map(|p| p.name.clone()))
        .or_else(|| ports.first().map(|p| p.name.clone()));
    let Some(name) = name else {
        println!("未发现串口设备（可用 --list-ports 查看）");
        return;
    };
    println!("监听串口 {name}，{seconds} 秒（Ctrl+C 退出）…");
    match serial::SerialHandle::open(&name, 9600) {
        Ok(mut handle) => {
            let mut last = LineBits::default();
            let mut have_last = false;
            let started = std::time::Instant::now();
            let mut last_print = std::time::Instant::now();
            let tick = std::time::Duration::from_millis(20);
            while started.elapsed() < std::time::Duration::from_secs(seconds.max(1)) {
                match handle.read_lines() {
                    Ok(lines) => {
                        if !have_last || lines != last {
                            println!(
                                "[{:>6}ms] CTS={} DSR={} DCD={} RI={} RTS={}",
                                started.elapsed().as_millis(),
                                lines.cts as u8,
                                lines.dsr as u8,
                                lines.dcd as u8,
                                lines.ri as u8,
                                lines.rts.map(|v| v as u8).unwrap_or(9)
                            );
                            last = lines;
                            have_last = true;
                            last_print = std::time::Instant::now();
                        } else if last_print.elapsed() > std::time::Duration::from_secs(2) {
                            println!(
                                "[{:>6}ms] 保持：CTS={} DSR={} DCD={} RI={}",
                                started.elapsed().as_millis(),
                                lines.cts as u8,
                                lines.dsr as u8,
                                lines.dcd as u8,
                                lines.ri as u8
                            );
                            last_print = std::time::Instant::now();
                        }
                    }
                    Err(err) => {
                        println!("读取失败：{err}");
                        return;
                    }
                }
                std::thread::sleep(tick);
            }
            println!("结束监听");
        }
        Err(err) => println!("打开串口 {name} 失败：{err}"),
    }
}

/// 发送一次测试按键：
/// - 默认发 `Ctrl+Shift+M`；
/// - `--send-test KeyA` 只发那个键；
/// - `--send-test --channel 1` 发送配置里通道 1 的绑定（验证“保存的绑定真的会发出去”）。
fn send_test(code: Option<&str>, channel: Option<u8>) {
    use crate::model::SendMode;
    let catalog = keys::catalog();
    let pick = |code: &str| catalog.iter().find(|k| k.code == code).cloned();
    let combo: Vec<_> = if let Some(ch) = channel {
        let cfg = config::load();
        cfg.channels
            .iter()
            .find(|c| c.id == ch)
            .map(|c| c.keys.clone())
            .unwrap_or_default()
    } else {
        match code {
            Some(single) if !single.is_empty() => pick(single).into_iter().collect(),
            _ => ["ControlLeft", "ShiftLeft", "KeyM"].iter().filter_map(|c| pick(c)).collect(),
        }
    };
    if combo.is_empty() {
        match channel {
            Some(ch) => println!("SEND-TEST FAIL: 通道{ch} 还没有配置快捷键"),
            None => println!("SEND-TEST FAIL: 未知按键 {code:?}"),
        }
        std::process::exit(1);
    }
    let mut sender = keys::KeySender::new(SendMode::Vk);
    match sender.press(&combo) {
        Ok(()) => {
            std::thread::sleep(Duration::from_millis(120));
            let _ = sender.release(&combo);
            println!("SEND-TEST OK: {}", combo.iter().map(|k| k.label.clone()).collect::<Vec<_>>().join("+"));
        }
        Err(err) => {
            println!("SEND-TEST FAIL: {err}");
            std::process::exit(1);
        }
    }
}

/// 不启动 GUI 的自检（可在 Windows 上直接运行验证核心逻辑）。
mod selftest {
    use super::*;
    use crate::debounce::{Debouncer, Edge};
    use crate::model::*;
    use std::time::Instant;

    /// 同时打印到控制台并落盘（Windows 上被杀软拖慢/挂起时也能看到进度）。
    fn emit(line: &str) {
        println!("{line}");
        use std::io::Write;
        let path = std::env::temp_dir().join("keybridge-selftest.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }

    pub fn run() -> i32 {
        let log_path = std::env::temp_dir().join("keybridge-selftest.log");
        let _ = std::fs::remove_file(&log_path);
        emit("SELFTEST START");
        let mut failed = 0usize;
        let mut check = |name: &str, ok: bool, detail: String| {
            if ok {
                emit(&format!("PASS {name}"));
            } else {
                failed += 1;
                emit(&format!("FAIL {name} :: {detail}"));
            }
        };

        // 1) 配置默认值
        let mut cfg = Config::default();
        crate::config::sanitize(&mut cfg);
        check(
            "config-sane",
            cfg.channels.len() == 1
                && cfg.serial.debounce_ms > 0
                && cfg.channels[0].id == 1,
            format!("channels={:?}", cfg.channels.iter().map(|c| c.id).collect::<Vec<_>>()),
        );

        // 2) 防抖：15ms 抖动序列应只在稳定后触发一次
        let t0 = Instant::now();
        let mut d = Debouncer::new(false, t0);
        let mut edges = Vec::new();
        // 0..10ms 抖动
        for i in 0..10 {
            let _ = d.update(i % 2 == 0, 15, t0 + Duration::from_millis(i));
        }
        // 之后保持高电平到 40ms
        for i in 10..40 {
            if let Some(e) = d.update(true, 15, t0 + Duration::from_millis(i)) {
                edges.push(e);
            }
        }
        check(
            "debounce-bounce",
            edges == vec![Edge::Pressed],
            format!("edges={edges:?}"),
        );

        // 3) 防抖：松开
        let mut release_edge = None;
        for i in 40..80 {
            if let Some(e) = d.update(false, 15, t0 + Duration::from_millis(i)) {
                release_edge = Some(e);
            }
        }
        check(
            "debounce-release",
            release_edge == Some(Edge::Released),
            format!("{release_edge:?}"),
        );

        // 4) 按键目录
        let catalog = crate::keys::catalog();
        check(
            "key-catalog",
            catalog.len() >= 80 && catalog.iter().any(|k| k.code == "F13"),
            format!("len={}", catalog.len()),
        );

        // 5) 规范化：修饰键在前 + 数量限制 + 未知键报错
        let ctrl = catalog.iter().find(|k| k.code == "ControlLeft").cloned().unwrap();
        let a = catalog.iter().find(|k| k.code == "KeyA").cloned().unwrap();
        let norm = crate::keys::normalize(&[a.clone(), ctrl.clone()]).unwrap_or_default();
        let ordered = norm.len() == 2 && norm[0].modifier && norm[0].code == "ControlLeft";
        let too_many = crate::keys::normalize(&[a.clone(), ctrl.clone(), a.clone(), ctrl.clone()]).is_err();
        let unknown = crate::keys::normalize(&[KeyStroke {
            code: "NoSuchKey".into(),
            label: "?".into(),
            vk: 1,
            scan: 1,
            extended: false,
            modifier: false,
        }])
        .is_err();
        check("key-normalize", ordered && too_many && unknown, format!("ordered={ordered}"));

        // 6) 冲突探测（不应崩溃；结果允许是 warn）
        let report = crate::conflict::probe(&norm);
        check(
            "conflict-probe",
            !report.message.is_empty(),
            format!("{:?}", report.kind),
        );
        emit(&format!("INFO conflict={:?} {}", report.level, report.message));

        // 7) 串口枚举（无设备时应返回空列表而不是崩溃）
        let ports = crate::serial::list_ports();
        emit(&format!("INFO ports={:?}", ports.iter().map(|p| p.name.clone()).collect::<Vec<_>>()));
        check("serial-enumerate", true, String::new());

        // 8) 极性换算：默认“有效电平=按下”，取反后反转
        check(
            "polarity",
            !crate::engine::logical_pressed(false, false)
                && crate::engine::logical_pressed(true, false)
                && crate::engine::logical_pressed(false, true)
                && !crate::engine::logical_pressed(true, true),
            "默认：level=按下".to_string(),
        );

        // 9) 开机自启动命令行格式
        let cmd_line = crate::autostart::build_command(std::path::Path::new("C:\\a b\\keybridge.exe"));
        check(
            "autostart-cmd",
            cmd_line == "\"C:\\a b\\keybridge.exe\" --minimized",
            cmd_line.clone(),
        );

        // 10) 系统保留键表
        check(
            "reserved-table",
            crate::conflict::reserved_shortcuts().len() >= 20,
            format!("len={}", crate::conflict::reserved_shortcuts().len()),
        );

        emit(&format!("INFO elevated={}", crate::elevation::is_elevated()));
        emit(&format!("SELFTEST {}", if failed == 0 { "PASS" } else { "FAIL" }));
        if failed == 0 {
            0
        } else {
            1
        }
    }
}


/// 单实例控制：命名互斥量 + 已有窗口置前。
mod single_instance {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, MessageBoxW, SetForegroundWindow, ShowWindow, MB_ICONINFORMATION, MB_OK,
        SW_RESTORE,
    };

    const MUTEX_NAME: &str = "Local\\KeyBridge.SingleInstance";
    const WINDOW_TITLE: &str = "KeyBridge · CH340 按键助手";

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// 获取单实例锁。返回 false 表示已有实例（已尝试把它的窗口置前），应直接退出。
    pub fn acquire() -> bool {
        let name = wide(MUTEX_NAME);
        // SAFETY: 传入合法的名字指针；句柄有意泄漏到进程结束（这样锁一直有效）。
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
        if handle.is_err() {
            // 创建失败时宁可不拦截，也不阻止程序启动
            return true;
        }
        // SAFETY: GetLastError 无参数、线程局部。
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if !already {
            return true;
        }

        // 已有实例：尝试把它的主窗口拉到前台（窗口隐藏到托盘时也能找到并显示）
        let title = wide(WINDOW_TITLE);
        // SAFETY: title 是 NUL 结尾的宽字符串；FindWindowW 只读取。
        let hwnd: HWND = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) }
            .unwrap_or(HWND::default());
        if !hwnd.is_invalid() {
            // SAFETY: hwnd 来自 FindWindowW，调用只影响该窗口的显示状态。
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return false;
        }

        // 找不到窗口（例如启动初期），给个提示后退出
        let text = wide("KeyBridge 已经在运行。\n请在任务栏托盘（键帽图标）中打开设置。");
        // SAFETY: 文本是 NUL 结尾的宽字符串，MessageBoxW 只读取。
        unsafe {
            let _ = MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                w!("KeyBridge"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
        false
    }
}
