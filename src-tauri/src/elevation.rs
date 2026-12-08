//! 管理员权限检测与“以管理员身份重启”。
//!
//! 只影响一件事：目标程序若以管理员身份运行，未提权的 KeyBridge 通过 `SendInput`
//! 注入的按键会被 UIPI 丢弃。检测到普通权限时，界面可以提示并提供一键提权重启。

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 当前进程是否已提权（按令牌的 TokenElevation 判断，UAC 过滤令牌会返回 false）。
pub fn is_elevated() -> bool {
    // SAFETY: 句柄都来自系统调用且在本函数内关闭；缓冲区大小与结构体一致。
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// 用 `runas` 动词重新启动自己（会弹 UAC）。成功发起后调用方应退出当前进程。
///
/// `extra_args` 会拼在命令行后面（例如 `--force-new-instance`，让新进程跳过单实例检查，
/// 避免旧进程还没退干净时被互斥量挡住）。
pub fn restart_as_admin(extra_args: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("获取程序路径失败: {e}"))?;
    let file = wide(&exe.display().to_string());
    let verb = wide("runas");
    let params = wide(extra_args);
    let dir = wide(
        &exe.parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    );
    // SAFETY: 三个字符串指针都在本函数栈上、以 NUL 结尾；ShellExecuteW 只读取。
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            if extra_args.trim().is_empty() {
                PCWSTR::null()
            } else {
                PCWSTR(params.as_ptr())
            },
            PCWSTR(dir.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 返回值 > 32 表示成功
    let code = result.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("以管理员身份启动失败（ShellExecute 返回 {code}）"))
    }
}
