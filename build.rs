const RCDATA_ASSETS: &[(u16, &str)] = &[
    (1001, "assets/pinyin.bin"),
    (1002, "assets/shutter.wav"),
    (1003, "crates/do-services/assets/pawnio/AMDFamily17.bin"),
    (1004, "crates/do-services/assets/pawnio/IntelMSR.bin"),
    (1005, "crates/do-services/assets/pawnio/LpcIO.bin"),
    (1006, "assets/i18n/en-US.json"),
    (1007, "assets/i18n/zh-TW.json"),
    (1008, "assets/i18n/ja-JP.json"),
    (1009, "assets/i18n/ko-KR.json"),
    (1010, "assets/i18n/es-ES.json"),
    (1011, "assets/i18n/fr-FR.json"),
    (1012, "assets/i18n/de-DE.json"),
    (1013, "assets/i18n/pt-BR.json"),
    (1014, "assets/i18n/ru-RU.json"),
    (1015, "assets/i18n/it-IT.json"),
];

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");
    for &(_, rel_path) in RCDATA_ASSETS {
        println!("cargo:rerun-if-changed={rel_path}");
    }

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

        let mut rc_content = String::new();
        for &(id, rel_path) in RCDATA_ASSETS {
            rc_content.push_str(&format!("{id} RCDATA \"{rel_path}\"\n"));
        }
        res.append_rc_content(&rc_content);

        res.compile()
            .unwrap_or_else(|e| panic!("winresource compile failed: {e}"));
    }
}
