//! 开机自启动：写当前用户注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`。
//!
//! 值名 `KeyBridge`，值内容为 `"<exe 绝对路径>" --minimized`；`--minimized` 让程序
//! 登录启动时直接进托盘、不弹主窗口。免管理员权限，取消勾选立即删除该值。

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "KeyBridge";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 生成要写入 Run 键的命令行：带引号的 exe 路径 + `--minimized`。
pub fn build_command(exe: &Path) -> String {
    format!("\"{}\" --minimized", exe.display())
}

fn current_command() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("keybridge.exe"));
    build_command(&exe)
}

/// 打开（必要时创建）Run 键。
fn open_run_key() -> Result<HKEY, String> {
    let sub = wide(RUN_KEY);
    let mut hkey = HKEY::default();
    // SAFETY: 子键名是 NUL 结尾宽字符串；句柄由系统写入，后续统一 RegCloseKey。
    let code = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(format!("打开注册表 Run 键失败（错误码 {}）", code.0));
    }
    Ok(hkey)
}

/// 开/关开机自启。`true` 写入条目，`false` 删除条目（不存在视为成功）。
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let hkey = open_run_key()?;
    let name = wide(VALUE_NAME);

    let result = if enabled {
        let cmd = current_command();
        // REG_SZ 需要 UTF-16LE 字节（含结尾 NUL）
        let mut data: Vec<u8> = Vec::with_capacity(cmd.len() * 2 + 2);
        for unit in cmd.encode_utf16().chain(std::iter::once(0)) {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        // SAFETY: hkey 有效、数据指针在本函数内有效，RegSetValueExW 只读取。
        let code = unsafe { RegSetValueExW(hkey, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&data)) };
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("写入开机自启动失败（错误码 {}）", code.0))
        }
    } else {
        // SAFETY: hkey 有效、名字指针有效。
        let code = unsafe { RegDeleteValueW(hkey, PCWSTR(name.as_ptr())) };
        if code == ERROR_SUCCESS || code == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("删除开机自启动失败（错误码 {}）", code.0))
        }
    };

    // SAFETY: hkey 由本函数打开，且只关闭一次。
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

/// 当前是否已写入 Run 键（仅用于日志/自愈判断）。
pub fn is_enabled() -> bool {
    let Ok(hkey) = open_run_key() else { return false };
    let name = wide(VALUE_NAME);
    let mut kind = 0u32;
    let mut size = 0u32;
    // SAFETY: 传 nullptr 缓冲区只查询类型与长度。
    let code = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind as *mut u32 as *mut _),
            None,
            Some(&mut size),
        )
    };
    // SAFETY: hkey 由本函数打开，且只关闭一次。
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    code == ERROR_SUCCESS
}

/// 启动时自愈：配置开着就确保条目正确，配置关着就清掉残留。
pub fn apply(enabled: bool) -> Result<(), String> {
    if enabled {
        let want = current_command();
        let have = read_value();
        if have.as_deref() == Some(want.as_str()) {
            return Ok(());
        }
        set_enabled(true)
    } else if is_enabled() {
        set_enabled(false)
    } else {
        Ok(())
    }
}

/// 读取 Run 键里当前的命令行（用于自愈时比较）。
fn read_value() -> Option<String> {
    let hkey = open_run_key().ok()?;
    let name = wide(VALUE_NAME);
    let mut kind = 0u32;
    let mut size = 0u32;
    // SAFETY: 先查长度。
    let code = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind as *mut u32 as *mut _),
            None,
            Some(&mut size),
        )
    };
    if code != ERROR_SUCCESS || size == 0 {
        // SAFETY: hkey 只关闭一次。
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }
    let mut buf = vec![0u8; size as usize + 2];
    let mut got = size;
    // SAFETY: buf 至少 size 字节，函数会写入实际长度。
    let code = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind as *mut u32 as *mut _),
            Some(buf.as_mut_ptr()),
            Some(&mut got),
        )
    };
    // SAFETY: hkey 只关闭一次。
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if code != ERROR_SUCCESS {
        return None;
    }
    let units: Vec<u16> = buf[..got as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_path_and_adds_flag() {
        let cmd = build_command(Path::new("C:\\Program Files\\KeyBridge\\keybridge.exe"));
        assert_eq!(cmd, "\"C:\\Program Files\\KeyBridge\\keybridge.exe\" --minimized");
    }
}
