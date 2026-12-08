//! 键表 + SendInput 发送（backend 实现，见 docs/ARCH.md §4.3）。
//!
//! 键表使用浏览器 `KeyboardEvent.code` 作为稳定标识，同时携带 Windows 虚拟键码
//! （VK）与 Set 1 硬件扫描码。发送层支持两种模式：
//!
//! - [`SendMode::Vk`]：`wVk = vk`，普通桌面程序兼容性最好（默认）；
//! - [`SendMode::Scan`]：`wScan = scan` + `KEYEVENTF_SCANCODE`，供 DirectInput /
//!   部分游戏使用。
//!
//! 扩展键（方向键、Insert/Delete/Home/End、NumLock、右 Alt/右 Ctrl、Win 等）会附加
//! `KEYEVENTF_EXTENDEDKEY`。所有按键事件在一个 `SendInput` 调用里批量提交。

use std::sync::OnceLock;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, VIRTUAL_KEY,
};

use crate::model::{KeyStroke, SendMode};

/// 静态键表条目：`(code, label, vk, scan, extended, modifier)`。
///
/// `code` 与浏览器 `KeyboardEvent.code` 对齐；`scan` 为 PC/AT Set 1 扫描码。
/// 修饰键的 VK 使用通用码（Ctrl=0x11 / Shift=0x10 / Alt=0x12 / Win=0x5B..0x5C），
/// 左右由 `scan` + `extended` 区分。
const RAW_KEYS: &[(&str, &str, u16, u32, bool, bool)] = &[
    // ── 字母 A–Z ────────────────────────────────────────────────────────────
    ("KeyA", "A", 0x41, 0x1E, false, false),
    ("KeyB", "B", 0x42, 0x30, false, false),
    ("KeyC", "C", 0x43, 0x2E, false, false),
    ("KeyD", "D", 0x44, 0x20, false, false),
    ("KeyE", "E", 0x45, 0x12, false, false),
    ("KeyF", "F", 0x46, 0x21, false, false),
    ("KeyG", "G", 0x47, 0x22, false, false),
    ("KeyH", "H", 0x48, 0x23, false, false),
    ("KeyI", "I", 0x49, 0x17, false, false),
    ("KeyJ", "J", 0x4A, 0x24, false, false),
    ("KeyK", "K", 0x4B, 0x25, false, false),
    ("KeyL", "L", 0x4C, 0x26, false, false),
    ("KeyM", "M", 0x4D, 0x32, false, false),
    ("KeyN", "N", 0x4E, 0x31, false, false),
    ("KeyO", "O", 0x4F, 0x18, false, false),
    ("KeyP", "P", 0x50, 0x19, false, false),
    ("KeyQ", "Q", 0x51, 0x10, false, false),
    ("KeyR", "R", 0x52, 0x13, false, false),
    ("KeyS", "S", 0x53, 0x1F, false, false),
    ("KeyT", "T", 0x54, 0x14, false, false),
    ("KeyU", "U", 0x55, 0x16, false, false),
    ("KeyV", "V", 0x56, 0x2F, false, false),
    ("KeyW", "W", 0x57, 0x11, false, false),
    ("KeyX", "X", 0x58, 0x2D, false, false),
    ("KeyY", "Y", 0x59, 0x15, false, false),
    ("KeyZ", "Z", 0x5A, 0x2C, false, false),
    // ── 数字 0–9（主键盘区）─────────────────────────────────────────────────
    ("Digit0", "0", 0x30, 0x0B, false, false),
    ("Digit1", "1", 0x31, 0x02, false, false),
    ("Digit2", "2", 0x32, 0x03, false, false),
    ("Digit3", "3", 0x33, 0x04, false, false),
    ("Digit4", "4", 0x34, 0x05, false, false),
    ("Digit5", "5", 0x35, 0x06, false, false),
    ("Digit6", "6", 0x36, 0x07, false, false),
    ("Digit7", "7", 0x37, 0x08, false, false),
    ("Digit8", "8", 0x38, 0x09, false, false),
    ("Digit9", "9", 0x39, 0x0A, false, false),
    // ── 功能键 F1–F24 ──────────────────────────────────────────────────────
    ("F1", "F1", 0x70, 0x3B, false, false),
    ("F2", "F2", 0x71, 0x3C, false, false),
    ("F3", "F3", 0x72, 0x3D, false, false),
    ("F4", "F4", 0x73, 0x3E, false, false),
    ("F5", "F5", 0x74, 0x3F, false, false),
    ("F6", "F6", 0x75, 0x40, false, false),
    ("F7", "F7", 0x76, 0x41, false, false),
    ("F8", "F8", 0x77, 0x42, false, false),
    ("F9", "F9", 0x78, 0x43, false, false),
    ("F10", "F10", 0x79, 0x44, false, false),
    ("F11", "F11", 0x7A, 0x57, false, false),
    ("F12", "F12", 0x7B, 0x58, false, false),
    ("F13", "F13", 0x7C, 0x64, false, false),
    ("F14", "F14", 0x7D, 0x65, false, false),
    ("F15", "F15", 0x7E, 0x66, false, false),
    ("F16", "F16", 0x7F, 0x67, false, false),
    ("F17", "F17", 0x80, 0x68, false, false),
    ("F18", "F18", 0x81, 0x69, false, false),
    ("F19", "F19", 0x82, 0x6A, false, false),
    ("F20", "F20", 0x83, 0x6B, false, false),
    ("F21", "F21", 0x84, 0x6C, false, false),
    ("F22", "F22", 0x85, 0x6D, false, false),
    ("F23", "F23", 0x86, 0x6E, false, false),
    ("F24", "F24", 0x87, 0x76, false, false),
    // ── 方向键 / 编辑键（均为扩展键）───────────────────────────────────────
    ("ArrowUp", "↑", 0x26, 0x48, true, false),
    ("ArrowDown", "↓", 0x28, 0x50, true, false),
    ("ArrowLeft", "←", 0x25, 0x4B, true, false),
    ("ArrowRight", "→", 0x27, 0x4D, true, false),
    ("Insert", "Ins", 0x2D, 0x52, true, false),
    ("Delete", "Del", 0x2E, 0x53, true, false),
    ("Home", "Home", 0x24, 0x47, true, false),
    ("End", "End", 0x23, 0x4F, true, false),
    ("PageUp", "PgUp", 0x21, 0x49, true, false),
    ("PageDown", "PgDn", 0x22, 0x51, true, false),
    // ── 控制键 ─────────────────────────────────────────────────────────────
    ("Backspace", "Backspace", 0x08, 0x0E, false, false),
    ("Tab", "Tab", 0x09, 0x0F, false, false),
    ("Enter", "Enter", 0x0D, 0x1C, false, false),
    ("NumpadEnter", "NumEnter", 0x0D, 0x1C, true, false),
    ("Space", "Space", 0x20, 0x39, false, false),
    ("Escape", "Esc", 0x1B, 0x01, false, false),
    ("CapsLock", "CapsLock", 0x14, 0x3A, false, false),
    ("PrintScreen", "PrtSc", 0x2C, 0x37, true, false),
    ("ScrollLock", "ScrLk", 0x91, 0x46, false, false),
    ("Pause", "Pause", 0x13, 0x45, false, false),
    ("NumLock", "NumLock", 0x90, 0x45, true, false),
    ("ContextMenu", "Menu", 0x5D, 0x5D, true, false),
    // ── 小键盘 ─────────────────────────────────────────────────────────────
    ("Numpad0", "Num0", 0x60, 0x52, false, false),
    ("Numpad1", "Num1", 0x61, 0x4F, false, false),
    ("Numpad2", "Num2", 0x62, 0x50, false, false),
    ("Numpad3", "Num3", 0x63, 0x51, false, false),
    ("Numpad4", "Num4", 0x64, 0x4B, false, false),
    ("Numpad5", "Num5", 0x65, 0x4C, false, false),
    ("Numpad6", "Num6", 0x66, 0x4D, false, false),
    ("Numpad7", "Num7", 0x67, 0x47, false, false),
    ("Numpad8", "Num8", 0x68, 0x48, false, false),
    ("Numpad9", "Num9", 0x69, 0x49, false, false),
    ("NumpadMultiply", "Num*", 0x6A, 0x37, false, false),
    ("NumpadAdd", "Num+", 0x6B, 0x4E, false, false),
    ("NumpadSubtract", "Num-", 0x6D, 0x4A, false, false),
    ("NumpadDecimal", "Num.", 0x6E, 0x53, false, false),
    ("NumpadDivide", "Num/", 0x6F, 0x35, true, false),
    // ── 修饰键（左/右使用各自专用 VK，否则右侧键会被系统当成左侧）──────────
    ("ControlLeft", "Ctrl", 0x11, 0x1D, false, true),   // VK_CONTROL
    ("ControlRight", "右Ctrl", 0xA3, 0x1D, true, true), // VK_RCONTROL
    ("ShiftLeft", "Shift", 0x10, 0x2A, false, true),    // VK_SHIFT
    ("ShiftRight", "右Shift", 0xA1, 0x36, false, true), // VK_RSHIFT
    ("AltLeft", "Alt", 0x12, 0x38, false, true),        // VK_MENU
    ("AltRight", "右Alt", 0xA5, 0x38, true, true),      // VK_RMENU
    ("MetaLeft", "Win", 0x5B, 0x5B, true, true),        // VK_LWIN
    ("MetaRight", "右Win", 0x5C, 0x5C, true, true),     // VK_RWIN
    // ── 标点 / 符号 ───────────────────────────────────────────────────────
    ("Backquote", "`", 0xC0, 0x29, false, false),
    ("Minus", "-", 0xBD, 0x0C, false, false),
    ("Equal", "=", 0xBB, 0x0D, false, false),
    ("BracketLeft", "[", 0xDB, 0x1A, false, false),
    ("BracketRight", "]", 0xDD, 0x1B, false, false),
    ("Backslash", "\\", 0xDC, 0x2B, false, false),
    ("IntlBackslash", "ISO\\", 0xE2, 0x56, false, false),
    ("Semicolon", ";", 0xBA, 0x27, false, false),
    ("Quote", "'", 0xDE, 0x28, false, false),
    ("Comma", ",", 0xBC, 0x33, false, false),
    ("Period", ".", 0xBE, 0x34, false, false),
    ("Slash", "/", 0xBF, 0x35, false, false),
];

/// 由静态条目构造 `KeyStroke` 列表。
fn build_catalog() -> Vec<KeyStroke> {
    RAW_KEYS
        .iter()
        .map(|&(code, label, vk, scan, extended, modifier)| KeyStroke {
            code: code.to_string(),
            label: label.to_string(),
            vk,
            scan,
            extended,
            modifier,
        })
        .collect()
}

/// 全局键表（首次调用时构造，之后复用）。
fn table() -> &'static [KeyStroke] {
    static TABLE: OnceLock<Vec<KeyStroke>> = OnceLock::new();
    TABLE.get_or_init(build_catalog).as_slice()
}

/// 全量按键目录（给前端做按键选择/校验）。
pub fn catalog() -> Vec<KeyStroke> {
    table().to_vec()
}

/// 按 `KeyboardEvent.code` 查一个键；未知 code 返回 `None`。
pub fn lookup(code: &str) -> Option<KeyStroke> {
    table().iter().find(|key| key.code == code).cloned()
}

/// 规范化快捷键组合。
///
/// - 数量必须为 1..=3；
/// - 每个 `code` 必须存在于键表，`vk` / `scan` / `extended` / `modifier` 一律以键表
///   为准（忽略前端传入值，避免不一致）；
/// - 重复的键会被去重（同一个键只保留一次）；
/// - 修饰键稳定排序到最前面，组内保持录制顺序。
pub fn normalize(keys: &[KeyStroke]) -> Result<Vec<KeyStroke>, String> {
    if keys.is_empty() {
        return Err("快捷键至少需要 1 个按键".to_string());
    }
    if keys.len() > 3 {
        return Err(format!("快捷键最多支持 3 个按键（当前 {} 个）", keys.len()));
    }

    let mut normalized: Vec<KeyStroke> = Vec::with_capacity(keys.len());
    for key in keys {
        let canonical = match lookup(&key.code) {
            Some(found) => found,
            None => return Err(format!("未知的按键：{}", key.code)),
        };
        if normalized.iter().any(|existing| existing.code == canonical.code) {
            continue;
        }
        normalized.push(canonical);
    }

    // `sort_by_key` 是稳定排序：修饰键在前，同组内保留用户顺序。
    normalized.sort_by_key(|key| !key.modifier);
    Ok(normalized)
}

/// 生成按下 / 抬起一个键所需的 `INPUT` 事件。
fn make_input(key: &KeyStroke, mode: SendMode, up: bool) -> INPUT {
    let mut flags = 0u32;
    if up {
        flags |= KEYEVENTF_KEYUP.0;
    }
    if key.extended {
        flags |= KEYEVENTF_EXTENDEDKEY.0;
    }

    let (w_vk, w_scan) = match mode {
        SendMode::Vk => (VIRTUAL_KEY(key.vk), 0u16),
        SendMode::Scan => {
            flags |= KEYEVENTF_SCANCODE.0;
            (VIRTUAL_KEY(0), key.scan as u16)
        }
    };

    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: w_vk,
                wScan: w_scan,
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 一次 `SendInput` 批量提交；返回实际注入的事件数。
fn send_events(inputs: &[INPUT]) -> usize {
    if inputs.is_empty() {
        return 0;
    }
    // SAFETY: `inputs` 是已完全初始化的连续数组，长度由切片自身给出；SendInput 只读取
    // 这块内存并把事件插入系统输入流，不会保留指针。
    let inserted = unsafe { SendInput(inputs, core::mem::size_of::<INPUT>() as i32) };
    inserted as usize
}

fn describe(keys: &[KeyStroke]) -> String {
    keys.iter().map(|key| key.label.as_str()).collect::<Vec<_>>().join("+")
}

/// 快捷键发送器：负责按下、释放与兜底释放。
///
/// 内部记录“当前仍处于按下状态”的键，供 [`KeySender::release_all`] 与 `Drop` 使用，
/// 避免暂定/断开连接时按键卡死。
pub struct KeySender {
    mode: SendMode,
    held: Vec<KeyStroke>,
}

impl KeySender {
    /// 用指定发送模式创建；初始没有按下的键。
    pub fn new(mode: SendMode) -> Self {
        Self { mode, held: Vec::new() }
    }

    /// 切换发送模式。
    ///
    /// 若当前仍有按下的键，会先用旧模式释放，避免“按下用旧模式、释放用新模式”
    /// 造成按键卡住。
    pub fn set_mode(&mut self, mode: SendMode) {
        if self.mode == mode {
            return;
        }
        self.release_all();
        self.mode = mode;
    }

    /// 按顺序按下按键（一次 `SendInput` 批量提交）；失败返回中文错误。
    ///
    /// 已经处于按下状态的键会被跳过，避免重复触发。
    pub fn press(&mut self, keys: &[KeyStroke]) -> Result<(), String> {
        let batch: Vec<KeyStroke> = keys
            .iter()
            .filter(|key| !self.held.iter().any(|held| held.code == key.code))
            .cloned()
            .collect();
        if batch.is_empty() {
            return Ok(());
        }

        let inputs: Vec<INPUT> = batch.iter().map(|key| make_input(key, self.mode, false)).collect();
        let inserted = send_events(&inputs);

        if inserted == inputs.len() {
            self.held.extend(batch);
            return Ok(());
        }

        // SendInput 按顺序注入，前 `inserted` 个事件可能已经生效；先把它们记为
        // “按下”，这样 release_all / Drop 仍能兜底释放。
        self.held.extend(batch.into_iter().take(inserted));
        Err(format!(
            "发送按键 {} 失败：SendInput 只注入了 {}/{} 个事件（可能被前台以管理员权限运行的程序拦截）",
            describe(keys),
            inserted,
            inputs.len()
        ))
    }

    /// 逆序释放按键（一次 `SendInput` 批量提交）；失败返回中文错误。
    ///
    /// 只释放本发送器记录为“按下”的键，避免误抬起用户自己按住的键。
    pub fn release(&mut self, keys: &[KeyStroke]) -> Result<(), String> {
        let mut batch: Vec<KeyStroke> = Vec::with_capacity(keys.len());
        for key in keys.iter().rev() {
            let is_held = self.held.iter().any(|held| held.code == key.code);
            let already_added = batch.iter().any(|queued| queued.code == key.code);
            if is_held && !already_added {
                batch.push(key.clone());
            }
        }
        if batch.is_empty() {
            return Ok(());
        }

        let inputs: Vec<INPUT> = batch.iter().map(|key| make_input(key, self.mode, true)).collect();
        let inserted = send_events(&inputs);

        // 已确认注入的键从跟踪表移除；未注入的保留，便于之后重试。
        for key in batch.iter().take(inserted) {
            self.held.retain(|held| held.code != key.code);
        }

        if inserted == inputs.len() {
            Ok(())
        } else {
            Err(format!(
                "释放按键 {} 失败：SendInput 只注入了 {}/{} 个事件",
                describe(keys),
                inserted,
                inputs.len()
            ))
        }
    }

    /// 释放全部仍被按住的键（安全兜底）；失败时尽力而为，不返回错误。
    pub fn release_all(&mut self) {
        if self.held.is_empty() {
            return;
        }

        let keys: Vec<KeyStroke> = self.held.iter().rev().cloned().collect();
        let inputs: Vec<INPUT> = keys.iter().map(|key| make_input(key, self.mode, true)).collect();
        let inserted = send_events(&inputs);

        for key in keys.iter().take(inserted) {
            self.held.retain(|held| held.code != key.code);
        }
    }

    /// 当前仍被按住的键（按按下顺序）。
    #[allow(dead_code)] // 契约 API（ARCH §4.3），供状态快照/调试面板使用。
    pub fn held(&self) -> &[KeyStroke] {
        &self.held
    }
}

impl Drop for KeySender {
    fn drop(&mut self) {
        // Drop 兜底：程序退出 / 通道被销毁时释放所有按下的键，避免系统里留下“卡键”。
        self.release_all();
    }
}
