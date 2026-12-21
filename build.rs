fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");

    #[cfg(target_os = "windows")]
    {
        let ver = env!("CARGO_PKG_VERSION");
        let file_ver = format!("{ver}.0");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set_manifest_file("assets/app.manifest");
        res.set("ProductName", "Desktop Assistant");
        res.set("FileDescription", "Desktop Assistant (Rust / Win32 + Direct2D)");
        res.set("CompanyName", "Xichen Studio");
        res.set("LegalCopyright", "Copyright (C) 2026 PowerPanda / Xichen Studio");
        res.set("InternalName", "DesktopAssistant");
        res.set("OriginalFilename", "DesktopAssistant.exe");
        res.set("ProductVersion", ver);
        res.set("FileVersion", &file_ver);
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource compile skipped or failed: {e}");
        }
    }
}
