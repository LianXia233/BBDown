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

#[cfg(windows)]
fn main() {
    view::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("BBDown GUI 目前仅支持 Windows（GPUI 桌面端）。命令行版本请使用 bbdown-cli。");
}
