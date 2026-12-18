//! 单实例命名管道唤醒（后台驻留秒开）与安全外链打开（零注入、零全局钩子、杀软友好）。

use std::sync::Arc;

#[cfg(windows)]
fn tools_pipe_name(session_id: u32, sid: &str) -> String {
    format!("TrueFluentVoiceIme.Tools.{session_id}.{sid}")
}

/// 若后台已有驻留的工具窗实例，向其安全命名管道发送目标页签编号（0..=3）并立即返回 `true`。
#[cfg(windows)]
pub fn try_activate_existing_instance(tab: i32) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, FILE_GENERIC_WRITE, OPEN_EXISTING,
    };

    let Ok(id) = voice_ime_win32::current_process_identity() else {
        return false;
    };
    let full = format!(r"\\.\pipe\{}", tools_pipe_name(id.session_id, &id.sid));
    let wide: Vec<u16> = OsStr::new(&full)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_WRITE,
            0,
            null_mut(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return false;
        }
        let byte = b'0'.saturating_add(tab.clamp(0, 3) as u8);
        let mut written: u32 = 0;
        let ok = WriteFile(handle, &byte as *const u8, 1, &mut written, null_mut()) != 0
            && written == 1;
        CloseHandle(handle);
        ok
    }
}

#[cfg(not(windows))]
pub fn try_activate_existing_instance(_tab: i32) -> bool {
    false
}

/// 启动当前用户专属的安全命名管道监听，收到唤醒字节后回调 `on_activate(tab_index)` 恢复窗体。
#[cfg(windows)]
pub fn spawn_activation_listener(
    rt: &Arc<tokio::runtime::Runtime>,
    on_activate: impl Fn(i32) + Send + Sync + 'static,
) {
    use tokio::io::AsyncReadExt;
    use voice_ime_win32::pipe_server::windows_pipe::create_secure_pipe_instance;

    let Ok(id) = voice_ime_win32::current_process_identity() else {
        return;
    };
    let pipe_name = tools_pipe_name(id.session_id, &id.sid);
    let sid = id.sid;
    let callback = Arc::new(on_activate);

    rt.spawn(async move {
        let mut first = true;
        loop {
            let mut server = match create_secure_pipe_instance(&pipe_name, &sid, first) {
                Ok(s) => {
                    first = false;
                    s
                }
                Err(_) => break,
            };
            if server.connect().await.is_err() {
                continue;
            }
            let mut buf = [0u8; 1];
            if server.read_exact(&mut buf).await.is_ok() {
                let tab = if (b'0'..=b'3').contains(&buf[0]) {
                    (buf[0] - b'0') as i32
                } else {
                    2
                };
                callback(tab);
            }
        }
    });
}

#[cfg(not(windows))]
pub fn spawn_activation_listener(
    _rt: &Arc<tokio::runtime::Runtime>,
    _on_activate: impl Fn(i32) + Send + Sync + 'static,
) {
}

/// 使用操作系统标准外壳打开 HTTPS 链接（不拉起 `cmd.exe` / PowerShell，杀软友好）。
pub fn open_external_url(url: &str) {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return;
    }
    #[cfg(windows)]
    {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// 使用操作系统标准外壳打开本地目录；只接受已存在目录，不经 cmd/PowerShell。
pub fn open_local_directory(path: &std::path::Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        return result as isize > 32;
    }
    #[cfg(target_os = "macos")]
    {
        return std::process::Command::new("open").arg(path).spawn().is_ok();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        return std::process::Command::new("xdg-open").arg(path).spawn().is_ok();
    }
    #[allow(unreachable_code)]
    false
}
