//! 安装版的应用身份（Windows）。安装包在开始菜单快捷方式上登记 AppUserModelID，
//! 程序启动时声明同一个 ID，通知和任务栏就显示为 Letterdesk；同时创建命名互斥量，
//! 安装和卸载程序据此提示用户先退出 Letterdesk。开发时直接运行的程序不做这些。

/// 开始菜单快捷方式和通知使用的 AppUserModelID，也是 winget 的包标识。
#[cfg_attr(not(windows), allow(dead_code))]
pub const APP_ID: &str = "Letterdesk.Letterdesk";

/// 安装包 `AppMutex` 检查的互斥量名称。
#[cfg_attr(not(windows), allow(dead_code))]
pub const RUNNING_MUTEX: &str = "Letterdesk.Running";

/// 由安装包安装：程序目录中有 Inno Setup 的卸载程序。
pub fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("unins000.exe").is_file()))
        .unwrap_or(false)
}

/// 声明应用身份并标记正在运行。只在安装版中调用。
#[cfg(windows)]
pub fn declare() {
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (app_id, mutex) = (wide(APP_ID), wide(RUNNING_MUTEX));
    // SAFETY: 两个参数都是以 0 结尾、在调用期间有效的 UTF-16 字符串；
    // 互斥量句柄有意保留到进程结束，由系统回收。
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr());
        CreateMutexW(std::ptr::null(), 0, mutex.as_ptr());
    }
}

#[cfg(not(windows))]
pub fn declare() {}
