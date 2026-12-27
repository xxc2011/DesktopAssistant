//! Embedded Windows PE `.rsrc` (`RT_RCDATA`) asset loader.
//!
//! All static binary/dictionary/audio assets are compiled into the executable's
//! standard `.rsrc` section as integer-ID `RCDATA` resources via `build.rs`
//! (`winresource`) instead of `include_bytes!` / `include_str!`. This keeps
//! `.rdata` small and low-entropy while preserving single-file `.exe` execution.

use std::collections::HashMap;
use std::path::Path;

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    FindResourceW, LoadResource, LockResource, SizeofResource,
};

/// `RT_RCDATA` resource type ID (10).
const RT_RCDATA_ID: usize = 10;

pub const ID_PINYIN_BIN: u16 = 1001;
pub const ID_SHUTTER_WAV: u16 = 1002;
pub const ID_PAWNIO_AMD_FAMILY17: u16 = 1003;
pub const ID_PAWNIO_INTEL_MSR: u16 = 1004;
pub const ID_PAWNIO_LPC_IO: u16 = 1005;
pub const ID_I18N_EN_US: u16 = 1006;
pub const ID_I18N_ZH_TW: u16 = 1007;
pub const ID_I18N_JA_JP: u16 = 1008;
pub const ID_I18N_KO_KR: u16 = 1009;
pub const ID_I18N_ES_ES: u16 = 1010;
pub const ID_I18N_FR_FR: u16 = 1011;
pub const ID_I18N_DE_DE: u16 = 1012;
pub const ID_I18N_PT_BR: u16 = 1013;
pub const ID_I18N_RU_RU: u16 = 1014;
pub const ID_I18N_IT_IT: u16 = 1015;

/// Complete `(resource_id, workspace_relative_path)` mapping matching `build.rs`.
pub const ALL_RESOURCES: &[(u16, &str)] = &[
    (ID_PINYIN_BIN, "assets/pinyin.bin"),
    (ID_SHUTTER_WAV, "assets/shutter.wav"),
    (
        ID_PAWNIO_AMD_FAMILY17,
        "crates/do-services/assets/pawnio/AMDFamily17.bin",
    ),
    (
        ID_PAWNIO_INTEL_MSR,
        "crates/do-services/assets/pawnio/IntelMSR.bin",
    ),
    (ID_PAWNIO_LPC_IO, "crates/do-services/assets/pawnio/LpcIO.bin"),
    (ID_I18N_EN_US, "assets/i18n/en-US.json"),
    (ID_I18N_ZH_TW, "assets/i18n/zh-TW.json"),
    (ID_I18N_JA_JP, "assets/i18n/ja-JP.json"),
    (ID_I18N_KO_KR, "assets/i18n/ko-KR.json"),
    (ID_I18N_ES_ES, "assets/i18n/es-ES.json"),
    (ID_I18N_FR_FR, "assets/i18n/fr-FR.json"),
    (ID_I18N_DE_DE, "assets/i18n/de-DE.json"),
    (ID_I18N_PT_BR, "assets/i18n/pt-BR.json"),
    (ID_I18N_RU_RU, "assets/i18n/ru-RU.json"),
    (ID_I18N_IT_IT, "assets/i18n/it-IT.json"),
];

static DISK_FALLBACK_CACHE: Lazy<Mutex<HashMap<u16, &'static [u8]>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Strictly loads an embedded `RT_RCDATA` resource from the current module's PE `.rsrc`.
/// Returns `None` if the resource is missing (for example, inside `cargo test` harnesses
/// that do not link the root binary's `.rsrc` section).
pub fn try_load_from_rsrc(id: u16) -> Option<&'static [u8]> {
    unsafe {
        let hmod = HMODULE::default();
        let hrsrc = FindResourceW(
            hmod,
            PCWSTR(id as usize as *const u16),
            PCWSTR(RT_RCDATA_ID as *const u16),
        );
        if hrsrc.is_invalid() {
            return None;
        }
        let size = SizeofResource(hmod, hrsrc) as usize;
        if size == 0 {
            return None;
        }
        let hglobal = LoadResource(hmod, hrsrc).ok()?;
        let ptr = LockResource(hglobal);
        if ptr.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr as *const u8, size))
    }
}

/// Loads a static resource by ID as a zero-copy `'static` byte slice from `.rsrc`.
///
/// Falls back to reading from the workspace root on disk ONLY when `FindResourceW`
/// fails (e.g., workspace `cargo test` executables that do not link the root `.rsrc`).
pub fn load_bytes(id: u16) -> &'static [u8] {
    if let Some(bytes) = try_load_from_rsrc(id) {
        return bytes;
    }

    let Some((_, rel_path)) = ALL_RESOURCES.iter().copied().find(|(rid, _)| *rid == id) else {
        return &[];
    };

    let mut cache = DISK_FALLBACK_CACHE.lock();
    if let Some(&cached) = cache.get(&id) {
        return cached;
    }

    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(|root| root.join(rel_path));

    let Some(path) = path else {
        return &[];
    };

    match std::fs::read(path) {
        Ok(vec) => {
            let leaked: &'static [u8] = Box::leak(vec.into_boxed_slice());
            cache.insert(id, leaked);
            leaked
        }
        Err(_) => &[],
    }
}

/// Loads a UTF-8 static resource by ID. Returns `""` if missing or invalid UTF-8.
pub fn load_str(id: u16) -> &'static str {
    std::str::from_utf8(load_bytes(id)).unwrap_or("")
}

/// Verifies strictly (without disk fallback) that all 15 resources are embedded in `.rsrc`.
pub fn verify_all_embedded() -> Result<(usize, usize), Vec<(u16, &'static str)>> {
    let mut missing = Vec::new();
    let mut total_bytes = 0usize;
    for &(id, rel_path) in ALL_RESOURCES {
        match try_load_from_rsrc(id) {
            Some(bytes) => total_bytes += bytes.len(),
            None => missing.push((id, rel_path)),
        }
    }
    if missing.is_empty() {
        Ok((ALL_RESOURCES.len(), total_bytes))
    } else {
        Err(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_resources_load_non_empty() {
        for &(id, rel_path) in ALL_RESOURCES {
            let bytes = load_bytes(id);
            assert!(
                !bytes.is_empty(),
                "resource {id} ({rel_path}) loaded empty"
            );
        }
    }

    #[test]
    fn all_i18n_resources_parse_as_json() {
        for id in ID_I18N_EN_US..=ID_I18N_IT_IT {
            let raw = load_str(id);
            let parsed: HashMap<String, String> =
                serde_json::from_str(raw).unwrap_or_else(|e| {
                    panic!("i18n resource {id} failed JSON parse: {e}");
                });
            assert!(
                !parsed.is_empty(),
                "i18n resource {id} parsed to empty map"
            );
        }
    }

    #[test]
    fn binary_asset_headers_are_valid() {
        let wav = load_bytes(ID_SHUTTER_WAV);
        assert!(
            wav.len() >= 12 && &wav[..4] == b"RIFF",
            "shutter.wav missing RIFF header"
        );
        let pinyin = load_bytes(ID_PINYIN_BIN);
        assert!(
            pinyin.len() >= 16,
            "pinyin.bin shorter than 16-byte header"
        );
    }
}
