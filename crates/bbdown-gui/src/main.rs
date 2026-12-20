//! BBDown desktop (GPUI) — Windows GUI front-end.
//!
//! On non-Windows targets this binary compiles to a stub so the workspace
//! (and Linux CI) does not need GPUI's native dependencies.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod config;
#[cfg(windows)]
mod text_input;
#[cfg(windows)]
mod view;

/// Release builds use the Windows GUI subsystem, so a panic would otherwise
/// vanish without a trace. Persist it to `crash.log` and show a message box.
#[cfg(windows)]
fn install_panic_hook() {
    use std::io::Write;

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);

        let log_dir = std::env::var_os("LOCALAPPDATA")
            .map(|d| std::path::PathBuf::from(d).join("BBDown").join("gui"))
            .unwrap_or_else(std::env::temp_dir);
        let _ = std::fs::create_dir_all(&log_dir);
        let log_path = log_dir.join("crash.log");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let _ = writeln!(file, "{info}\n");
        }

        let body = format!(
            "BBDown GUI 发生错误并即将退出：\n\n{info}\n\n错误日志：{}",
            log_path.display()
        );
        let wide_body: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_title: Vec<u16> = "BBDown".encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                wide_body.as_ptr(),
                wide_title.as_ptr(),
                windows_sys::Win32::UI::WindowsAndMessaging::MB_OK
                    | windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
    }));
}

#[cfg(windows)]
fn main() {
    install_panic_hook();
    view::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("BBDown GUI 目前仅支持 Windows（GPUI 桌面端）。命令行版本请使用 bbdown-cli。");
}
