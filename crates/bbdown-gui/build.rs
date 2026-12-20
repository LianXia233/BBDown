//! Embeds the application icon and version metadata into the Windows exe.
//!
//! The resource id of the icon must be `1`: GPUI's Windows backend loads the
//! window / taskbar icon via `LoadImageW(module, MAKEINTRESOURCE(1), ...)`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/app.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/app.ico");
    res.set("ProductName", "BBDown");
    res.set("FileDescription", "BBDown · Bilibili 下载器（GPUI 桌面端）");
    res.set("OriginalFilename", "bbdown-gui.exe");
    res.set("CompanyName", "LianXia233");
    res.set("LegalCopyright", "Copyright (c) LianXia233");
    res.set("InternalName", "bbdown-gui");

    if let Err(e) = res.compile() {
        // Cross-compiling without a resource compiler (windres) should not
        // break `cargo check`/`clippy`; the real release is built on Windows.
        println!("cargo:warning=failed to embed Windows resources: {e}");
    }
}
