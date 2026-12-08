//! 快捷键冲突探测（backend 实现，见 docs/ARCH.md §4.4）。
//!
//! Windows 没有“枚举已注册热键”的公开 API，因此分三层判断：
//! 1. 内置系统保留热键表（Win+L、Win+D、Alt+Tab、Ctrl+Alt+Del…）→ `warn/systemReserved`；
//! 2. 修饰键组合用 `RegisterHotKey` 在隐藏消息窗口上试探：
//!    `ERROR_HOTKEY_ALREADY_REGISTERED(1409)` → `warn/registeredByOther`，
//!    其它失败 → `info/unsupported`，成功 → 立即注销并返回 `none/ok`；
//! 3. 只有修饰键 → `info/singleModifier`；多个非修饰键等无法表达的组合 → `info/unsupported`。
//!
//! 注意：`RegisterHotKey` 的 `hWnd` 必须由**调用线程**创建（跨线程会得到 1408
//! “无效窗口；它属于另一线程”），所以隐藏窗口的创建、注册与注销都在同一个专用线程里
//! 完成；`probe()` 只通过 channel 投递请求并等待结果（800ms 超时）。
//!
//! 任何路径都不 panic：探测失败只降级为提示，不阻断用户保存。

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, ERROR_HOTKEY_ALREADY_REGISTERED, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, RegisterClassW,
    TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW, WNDCLASS_STYLES,
    WM_APP,
};

use crate::keys::normalize as normalize_keys;
use crate::model::{ConflictLevel, ConflictReport, KeyStroke};

/// 系统保留快捷键（展示用）：`(组合, 中文说明)`。
///
/// 这些组合由 Windows 自己占用，注册探测通常会被系统拒绝；即使 `RegisterHotKey`
/// 意外成功，也不代表能正常触发，所以统一按“不可用/可能被抢”提示。
static RESERVED_SHORTCUTS: &[(&str, &str)] = &[
    ("Win+L", "锁定电脑"),
    ("Win+D", "显示桌面"),
    ("Win+E", "打开文件资源管理器"),
    ("Win+R", "打开“运行”对话框"),
    ("Win+I", "打开 Windows 设置"),
    ("Win+Tab", "打开任务视图"),
    ("Win+Space", "切换输入法 / 键盘布局"),
    ("Win+Shift+S", "屏幕截图（截图工具）"),
    ("Win+S", "打开搜索"),
    ("Win+A", "打开快速设置"),
    ("Win+X", "打开快速链接菜单"),
    ("Win+P", "投影 / 切换显示模式"),
    ("Win+V", "打开剪贴板历史"),
    ("Win+.", "打开表情符号面板"),
    ("Win+G", "打开游戏栏"),
    ("Win+H", "语音输入"),
    ("Win+K", "连接无线显示 / 音频设备"),
    ("Win+U", "打开辅助功能设置"),
    ("Win+PrtScn", "截取全屏并保存到图片文件夹"),
    ("Win+←", "把当前窗口贴靠到左侧"),
    ("Win+→", "把当前窗口贴靠到右侧"),
    ("Win+↑", "最大化当前窗口"),
    ("Win+↓", "还原 / 最小化当前窗口"),
    ("Win+,", "临时查看桌面"),
    ("Win+Ctrl+D", "新建虚拟桌面"),
    ("Win+Ctrl+←", "切换到左侧虚拟桌面"),
    ("Win+Ctrl+→", "切换到右侧虚拟桌面"),
    ("Win+Ctrl+F4", "关闭当前虚拟桌面"),
    ("Win+Shift+←", "把窗口移到左侧显示器"),
    ("Win+Shift+→", "把窗口移到右侧显示器"),
    ("Alt+Tab", "切换窗口"),
    ("Alt+F4", "关闭当前窗口"),
    ("Alt+PrtScn", "截取当前窗口到剪贴板"),
    ("Alt+Shift", "切换键盘布局"),
    ("Ctrl+Alt+Del", "打开安全选项界面"),
    ("Ctrl+Shift+Esc", "打开任务管理器"),
    ("Ctrl+Esc", "打开开始菜单"),
    ("Ctrl+Alt+Tab", "显示所有打开的窗口（保持切换视图）"),
];

/// 内置保留键（提供给用户选择/展示的完整列表）。
pub fn reserved_shortcuts() -> &'static [(&'static str, &'static str)] {
    RESERVED_SHORTCUTS
}

/// 修饰键位掩码。
const MOD_CTRL_MASK: u8 = 0b0001;
const MOD_ALT_MASK: u8 = 0b0010;
const MOD_SHIFT_MASK: u8 = 0b0100;
const MOD_WIN_MASK: u8 = 0b1000;

/// 内置保留键的可匹配条目：修饰键掩码 + 唯一非修饰键的 VK。
struct ReservedHotkey {
    mods: u8,
    vk: u16,
    combo: &'static str,
}

/// 与 [`RESERVED_SHORTCUTS`] 一一对应的匹配表；说明文字从展示表里查，避免重复维护。
static RESERVED_HOTKEYS: &[ReservedHotkey] = &[
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x4C, combo: "Win+L" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x44, combo: "Win+D" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x45, combo: "Win+E" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x52, combo: "Win+R" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x49, combo: "Win+I" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x09, combo: "Win+Tab" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x20, combo: "Win+Space" },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_SHIFT_MASK, vk: 0x53, combo: "Win+Shift+S" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x53, combo: "Win+S" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x41, combo: "Win+A" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x58, combo: "Win+X" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x50, combo: "Win+P" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x56, combo: "Win+V" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0xBE, combo: "Win+." },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x47, combo: "Win+G" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x48, combo: "Win+H" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x4B, combo: "Win+K" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x55, combo: "Win+U" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x2C, combo: "Win+PrtScn" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x25, combo: "Win+←" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x27, combo: "Win+→" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x26, combo: "Win+↑" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0x28, combo: "Win+↓" },
    ReservedHotkey { mods: MOD_WIN_MASK, vk: 0xBC, combo: "Win+," },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_CTRL_MASK, vk: 0x44, combo: "Win+Ctrl+D" },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_CTRL_MASK, vk: 0x25, combo: "Win+Ctrl+←" },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_CTRL_MASK, vk: 0x27, combo: "Win+Ctrl+→" },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_CTRL_MASK, vk: 0x73, combo: "Win+Ctrl+F4" },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_SHIFT_MASK, vk: 0x25, combo: "Win+Shift+←" },
    ReservedHotkey { mods: MOD_WIN_MASK | MOD_SHIFT_MASK, vk: 0x27, combo: "Win+Shift+→" },
    ReservedHotkey { mods: MOD_ALT_MASK, vk: 0x09, combo: "Alt+Tab" },
    ReservedHotkey { mods: MOD_ALT_MASK, vk: 0x73, combo: "Alt+F4" },
    ReservedHotkey { mods: MOD_ALT_MASK, vk: 0x2C, combo: "Alt+PrtScn" },
    ReservedHotkey { mods: MOD_CTRL_MASK | MOD_ALT_MASK, vk: 0x2E, combo: "Ctrl+Alt+Del" },
    ReservedHotkey { mods: MOD_CTRL_MASK | MOD_SHIFT_MASK, vk: 0x1B, combo: "Ctrl+Shift+Esc" },
    ReservedHotkey { mods: MOD_CTRL_MASK, vk: 0x1B, combo: "Ctrl+Esc" },
    ReservedHotkey { mods: MOD_CTRL_MASK | MOD_ALT_MASK, vk: 0x09, combo: "Ctrl+Alt+Tab" },
];

/// 探测线程要执行的注册请求（`mods` / `vk` 已由调用方归一化）。
struct ProbeRequest {
    mods: HOT_KEY_MODIFIERS,
    vk: u32,
    reply: mpsc::Sender<ProbeOutcome>,
}

/// 探测线程回传的结果。
enum ProbeOutcome {
    /// 注册成功（已立即注销）。
    Registered,
    /// `ERROR_HOTKEY_ALREADY_REGISTERED`：已被其它程序占用。
    AlreadyRegistered,
    /// 其它 Win32 错误码。
    Failed(u32),
}

/// 探测工作线程：隐藏消息窗口 + 请求通道。
///
/// `RegisterHotKey` 要求 `hWnd` 属于**调用线程**，在别的线程直接用这个句柄会得到
/// 错误 1408（“无效窗口；它属于另一线程”）。因此真正调用 `RegisterHotKey` 的代码
/// 必须跑在创建窗口的这个线程里；调用方只投递请求并等待结果。
struct ProbeWorker {
    hwnd: isize,
    requests: mpsc::Sender<ProbeRequest>,
}

/// 探测工作线程单例；`None` 表示窗口创建失败（只尝试一次）。
static PROBE_WORKER: OnceLock<Option<ProbeWorker>> = OnceLock::new();

/// 隐藏消息窗口线程的名称（便于调试时在调试器里辨认）。
const PROBE_THREAD_NAME: &str = "keybridge-hotkey-probe";

/// 唤醒探测线程消息循环的自定义消息（只用于通知“请求通道里有新请求”）。
///
/// `WM_APP` 起始的自定义消息不会被系统或默认窗口过程占用。
const WM_APP_PROBE: u32 = WM_APP + 1;

/// 等待探测线程返回结果的上限；超时只降级为 `info/unsupported`，不 panic。
const PROBE_TIMEOUT: Duration = Duration::from_millis(800);

fn level_report(
    level: ConflictLevel,
    kind: &str,
    message: impl Into<String>,
) -> ConflictReport {
    ConflictReport { level, kind: kind.to_string(), message: message.into() }
}

/// 取内置保留键的中文说明。
fn reserved_description(combo: &str) -> &'static str {
    RESERVED_SHORTCUTS
        .iter()
        .find(|(name, _)| *name == combo)
        .map(|(_, description)| *description)
        .unwrap_or("Windows 系统快捷键")
}

/// 计算一组键里的修饰键位掩码。
///
/// 键表里左右修饰键使用各自专用 VK（VK_RCONTROL / VK_RSHIFT / VK_RMENU 等），
/// 这里统一归一化成同一位，否则“右 Ctrl + Alt + Del”之类的组合会被漏判。
fn modifier_mask(keys: &[KeyStroke]) -> u8 {
    keys.iter().filter(|key| key.modifier).fold(0u8, |mask, key| {
        mask | match key.vk {
            0x11 | 0xA2 | 0xA3 => MOD_CTRL_MASK, // VK_CONTROL / VK_LCONTROL / VK_RCONTROL
            0x12 | 0xA4 | 0xA5 => MOD_ALT_MASK,  // VK_MENU / VK_LMENU / VK_RMENU
            0x10 | 0xA0 | 0xA1 => MOD_SHIFT_MASK, // VK_SHIFT / VK_LSHIFT / VK_RSHIFT
            0x5B | 0x5C => MOD_WIN_MASK,          // VK_LWIN / VK_RWIN
            _ => 0,
        }
    })
}

/// 判断组合是否命中内置系统保留热键。
fn reserved_hit(keys: &[KeyStroke]) -> Option<(&'static str, &'static str)> {
    let mask = modifier_mask(keys);
    let plain: Vec<&KeyStroke> = keys.iter().filter(|key| !key.modifier).collect();

    if plain.len() == 1 {
        let vk = plain[0].vk;
        for hotkey in RESERVED_HOTKEYS {
            if hotkey.mods == mask && hotkey.vk == vk {
                return Some((hotkey.combo, reserved_description(hotkey.combo)));
            }
        }
        return None;
    }

    // 纯修饰键组合：Alt+Shift 在 Windows 里用于切换键盘布局。
    if plain.is_empty() && keys.len() == 2 && mask == (MOD_ALT_MASK | MOD_SHIFT_MASK) {
        return Some(("Alt+Shift", reserved_description("Alt+Shift")));
    }

    None
}

/// 用 `RegisterHotKey` 探测是否被其它程序占用。
///
/// 返回 `(level, kind, message)` 形式的 [`ConflictReport`]；永不 panic，也不阻断保存。
pub fn probe(keys: &[KeyStroke]) -> ConflictReport {
    let normalized = match normalize_keys(keys) {
        Ok(keys) => keys,
        Err(error) => return level_report(ConflictLevel::Info, "unsupported", error),
    };

    // 第 1 层：内置系统保留组合。
    if let Some((combo, description)) = reserved_hit(&normalized) {
        return level_report(
            ConflictLevel::Warn,
            "systemReserved",
            format!("“{combo}”是 Windows 系统保留快捷键（{description}），可能无法按预期触发"),
        );
    }

    let modifiers: Vec<&KeyStroke> = normalized.iter().filter(|key| key.modifier).collect();
    let plain: Vec<&KeyStroke> = normalized.iter().filter(|key| !key.modifier).collect();

    // 第 3 层：只有修饰键 → 提示需要搭配普通键。
    if plain.is_empty() {
        if modifiers.len() == 1 {
            return level_report(
                ConflictLevel::Info,
                "singleModifier",
                format!(
                    "只绑定了修饰键（{}），建议再搭配一个普通键，例如 Ctrl + M",
                    modifiers[0].label
                ),
            );
        }
        return level_report(
            ConflictLevel::Info,
            "unsupported",
            "组合里只有修饰键，Windows 热键接口需要一个普通键",
        );
    }

    // 多于一个非修饰键时无法用 RegisterHotKey 表达。
    if plain.len() > 1 {
        return level_report(
            ConflictLevel::Info,
            "unsupported",
            "包含多个非修饰键，无法用 Windows 热键接口探测占用（仍会作为发送快捷键工作）",
        );
    }

    // ARCH §4.4：没有修饰键的组合按“无法用 RegisterHotKey 表达”处理。
    if modifiers.is_empty() {
        return level_report(
            ConflictLevel::Info,
            "unsupported",
            "没有 Ctrl/Alt/Shift/Win 修饰键，Windows 热键组合探测不适用（该键会直接发送）",
        );
    }

    // 第 2 层：把注册请求交给“创建隐藏窗口的线程”执行。
    // RegisterHotKey 要求 hWnd 属于调用线程，跨线程直接调用会返回 1408（无效窗口；它
    // 属于另一线程），所以这里只投递请求 + 唤醒消息循环，真正的注册/注销在探测线程里
    // 完成（800ms 超时，失败只降级）。
    let worker = match probe_worker() {
        Some(worker) => worker,
        None => {
            return level_report(
                ConflictLevel::Info,
                "unsupported",
                "无法创建热键探测窗口，已跳过全局占用检查",
            );
        }
    };

    let mut mods = HOT_KEY_MODIFIERS(0);
    if modifier_mask(&normalized) & MOD_CTRL_MASK != 0 {
        mods = mods | MOD_CONTROL;
    }
    if modifier_mask(&normalized) & MOD_ALT_MASK != 0 {
        mods = mods | MOD_ALT;
    }
    if modifier_mask(&normalized) & MOD_SHIFT_MASK != 0 {
        mods = mods | MOD_SHIFT;
    }
    if modifier_mask(&normalized) & MOD_WIN_MASK != 0 {
        mods = mods | MOD_WIN;
    }
    let vk = plain[0].vk as u32;

    let (reply_tx, reply_rx) = mpsc::channel::<ProbeOutcome>();
    if worker.requests.send(ProbeRequest { mods, vk, reply: reply_tx }).is_err() {
        return level_report(
            ConflictLevel::Info,
            "unsupported",
            "热键探测线程已退出，已跳过全局占用检查",
        );
    }

    // 唤醒可能阻塞在 GetMessageW 的探测线程；PostMessage 失败只影响时延，下面用超时兜底。
    let hwnd = HWND(worker.hwnd as *mut core::ffi::c_void);
    let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_PROBE, WPARAM(0), LPARAM(0)) };

    match reply_rx.recv_timeout(PROBE_TIMEOUT) {
        Ok(ProbeOutcome::Registered) => ConflictReport::ok(),
        Ok(ProbeOutcome::AlreadyRegistered) => level_report(
            ConflictLevel::Warn,
            "registeredByOther",
            "该组合已被其它程序注册为全局热键（可能仍可用，但会被抢占）",
        ),
        Ok(ProbeOutcome::Failed(code)) => level_report(
            ConflictLevel::Info,
            "unsupported",
            format!("无法通过系统热键接口确认占用情况（错误码 {code}）"),
        ),
        Err(_) => level_report(
            ConflictLevel::Info,
            "unsupported",
            "热键探测超时，已跳过全局占用检查",
        ),
    }
}

/// 生成一个合法的热键 ID（应用自定义范围 0x0001..=0xBFFF）。
fn next_hotkey_id() -> i32 {
    static NEXT_ID: AtomicI32 = AtomicI32::new(1);
    let value = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    (value & 0x3FFF).max(1)
}

/// 探测工作线程的入口（首次调用时创建，之后复用）。
fn probe_worker() -> Option<&'static ProbeWorker> {
    PROBE_WORKER.get_or_init(spawn_probe_worker).as_ref()
}

/// 探测窗口句柄：首次调用时在专用线程里创建隐藏消息窗口，之后返回同一个句柄。
///
/// 返回 0 表示创建失败（此时 `probe` 会降级为 `info/unsupported`）。
///
/// 注意：该句柄属于探测线程，不能在调用线程上直接用于 `RegisterHotKey`。
#[allow(dead_code)] // 契约 API（ARCH §4.4），供诊断/日志展示；probe 内部走 worker 通道。
pub fn probe_hwnd() -> isize {
    probe_worker().map(|worker| worker.hwnd).unwrap_or(0)
}

/// 创建隐藏消息窗口线程，并等待它把窗口句柄回传。
fn spawn_probe_worker() -> Option<ProbeWorker> {
    let (request_tx, request_rx) = mpsc::channel::<ProbeRequest>();
    let (ready_tx, ready_rx) = mpsc::channel::<isize>();

    let spawned = std::thread::Builder::new()
        .name(PROBE_THREAD_NAME.to_string())
        .spawn(move || {
            let hwnd = match create_message_window() {
                Ok(hwnd) => hwnd,
                Err(_) => {
                    let _ = ready_tx.send(0);
                    return;
                }
            };
            let _ = ready_tx.send(hwnd.0 as isize);

            // 窗口与消息循环必须在该线程：RegisterHotKey 只接受本线程创建的 hWnd。
            // 线程随进程退出而结束。
            worker_loop(hwnd, request_rx);
        });

    if spawned.is_err() {
        return None;
    }

    match ready_rx.recv_timeout(Duration::from_millis(1500)) {
        Ok(0) => None,
        Ok(hwnd) => Some(ProbeWorker { hwnd, requests: request_tx }),
        Err(_) => None,
    }
}

/// 创建 `HWND_MESSAGE` 类型的隐藏窗口。
fn create_message_window() -> Result<HWND, String> {
    // 类名只需进程内唯一；probe_hwnd 的 OnceLock 保证只创建一次。
    const CLASS_NAME: &[u16] = &[
        b'K' as u16,
        b'e' as u16,
        b'y' as u16,
        b'B' as u16,
        b'r' as u16,
        b'i' as u16,
        b'd' as u16,
        b'g' as u16,
        b'e' as u16,
        b'H' as u16,
        b'o' as u16,
        b't' as u16,
        b'k' as u16,
        b'e' as u16,
        b'y' as u16,
        b'P' as u16,
        b'r' as u16,
        b'o' as u16,
        b'b' as u16,
        b'e' as u16,
        0,
    ];
    let class_name: Vec<u16> = CLASS_NAME.to_vec();

    // SAFETY: 传空模块名表示取当前进程的模块句柄；失败返回 Err，不会 panic。
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|error| format!("获取模块句柄失败：{error}"))?;
    let instance = HINSTANCE::from(module);

    // 使用 windows crate 的官方 WNDCLASSW / RegisterClassW（Cargo.toml 已启用
    // Win32_Graphics_Gdi）；消息窗口不需要图标/光标/背景/菜单，其余字段保持默认空值。
    let window_class = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };

    // SAFETY: 类名指针指向本函数内有效的宽字符串；结构体字段均已初始化。
    // 返回 0 表示注册失败（例如类名已被占用）；仍继续尝试创建窗口。
    let _atom = unsafe { RegisterClassW(&window_class) };

    // SAFETY: 类名指针有效；HWND_MESSAGE 表示“仅消息窗口”（不显示、不占任务栏）；
    // 宽高 0、无菜单、无父窗口，窗口过程为上面的 window_proc。
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
    }
    .map_err(|error| format!("创建隐藏消息窗口失败：{error}"))?;

    Ok(hwnd)
}

/// 窗口过程：消息窗口不处理任何消息，全部交给系统默认过程。
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 由系统在窗口所属线程调用；参数均为系统传入的有效值，直接转发给默认过程。
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// 探测线程主循环：泵消息 + 处理注册请求。
///
/// 调用方投递请求后会 `PostMessage(WM_APP_PROBE)` 唤醒这里；`GetMessageW` 返回 0
/// （WM_QUIT）或 -1（错误）时退出。
fn worker_loop(hwnd: HWND, requests: mpsc::Receiver<ProbeRequest>) {
    let mut message = MSG::default();
    loop {
        // SAFETY: &mut message 指向本线程栈上的有效内存；None 表示读取本线程全部消息。
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == 0 || result.0 == -1 {
            break;
        }

        if message.message != WM_APP_PROBE {
            // 普通窗口消息照常分发；自定义唤醒消息不需要窗口过程处理。
            // SAFETY: 消息结构已由 GetMessageW 填充；两个函数只读取它。
            unsafe {
                let _ = TranslateMessage(&message);
                let _ = DispatchMessageW(&message);
            }
        }

        // 先处理请求再回到 GetMessageW，保证探测不会因为等待下一条消息而超时。
        handle_probe_requests(hwnd, &requests);
    }
}

/// 在探测线程内执行注册/注销探测，并通过请求自带的 reply 通道回传结果。
fn handle_probe_requests(hwnd: HWND, requests: &mpsc::Receiver<ProbeRequest>) {
    while let Ok(request) = requests.try_recv() {
        let id = next_hotkey_id();
        // SAFETY: hwnd 由本线程创建（worker_loop 所在线程），满足 RegisterHotKey 的
        // 线程归属要求；id 在允许范围内；mods/vk 已归一化。系统不保留指针。
        let outcome = match unsafe { RegisterHotKey(Some(hwnd), id, request.mods, request.vk) } {
            Ok(()) => {
                // 探测成功必须立即注销，避免真的占用用户的热键。
                // SAFETY: 刚刚用同一 hwnd/id 注册成功，注销参数与注册一致。
                let _ = unsafe { UnregisterHotKey(Some(hwnd), id) };
                ProbeOutcome::Registered
            }
            Err(_) => {
                // windows crate 已在返回 Err 时读过一次 GetLastError；该值在被其它 Win32
                // 调用覆盖前保持有效，这里再读一次与 1409 精确比较。
                // SAFETY: GetLastError 无参数、线程局部。
                let code = unsafe { GetLastError() };
                if code == ERROR_HOTKEY_ALREADY_REGISTERED {
                    ProbeOutcome::AlreadyRegistered
                } else {
                    ProbeOutcome::Failed(code.0)
                }
            }
        };
        let _ = request.reply.send(outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(code: &str, vk: u16, modifier: bool) -> KeyStroke {
        KeyStroke {
            code: code.to_string(),
            label: code.to_string(),
            vk,
            scan: 0,
            extended: false,
            modifier,
        }
    }

    #[test]
    fn reserved_list_is_long_and_unique() {
        assert!(RESERVED_SHORTCUTS.len() >= 20);
        let combos: std::collections::HashSet<&str> =
            RESERVED_SHORTCUTS.iter().map(|(combo, _)| *combo).collect();
        assert_eq!(combos.len(), RESERVED_SHORTCUTS.len(), "保留键列表不应重复");
    }

    #[test]
    fn detects_win_l() {
        let keys = [stroke("MetaLeft", 0x5B, true), stroke("KeyL", 0x4C, false)];
        let hit = reserved_hit(&keys);
        assert_eq!(hit.map(|(combo, _)| combo), Some("Win+L"));
    }

    #[test]
    fn detects_ctrl_alt_del() {
        let keys = [
            stroke("ControlLeft", 0x11, true),
            stroke("AltLeft", 0x12, true),
            stroke("Delete", 0x2E, false),
        ];
        assert!(reserved_hit(&keys).is_some());
    }

    #[test]
    fn normal_combination_is_not_reserved() {
        let keys = [stroke("ControlLeft", 0x11, true), stroke("KeyM", 0x4D, false)];
        assert!(reserved_hit(&keys).is_none());
    }
}
