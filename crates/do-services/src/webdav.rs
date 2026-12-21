use anyhow::{bail, Result};
use base64::Engine;
use chrono::Local;
use do_core::config::WebDavCfg;
use do_core::note_store::{self, SyncPackage};
use std::io::Read;

const PROPFIND_BODY: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#;

pub fn build_dir_uri(raw_url: &str, remote_dir: &str) -> Result<String> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("请填写 WebDAV 服务器地址");
    }
    let lower = trimmed.to_ascii_lowercase();
    let base = if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        bail!("WebDAV 服务器地址仅支持 http:// 或 https:// 协议");
    } else {
        format!("https://{}", trimmed)
    };
    let dir = remote_dir.trim().trim_matches('/');
    if dir.is_empty() {
        return Ok(format!("{}/", base));
    }
    let segs: Vec<String> = dir
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .map(encode_segment)
        .collect();
    Ok(format!("{}/{}/", base, segs.join("/")))
}

pub fn build_file_uri(raw_url: &str, remote_dir: &str) -> Result<String> {
    let dir = build_dir_uri(raw_url, remote_dir)?;
    Ok(format!("{}desktop-organizer-notes.json", dir))
}

fn encode_segment(seg: &str) -> String {
    let mut out = String::new();
    for b in seg.as_bytes() {
        let ch = *b as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn auth_header(cfg: &WebDavCfg) -> String {
    let pass = cfg.plain_password();
    let raw = format!("{}:{}", cfg.username, pass);
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(raw.as_bytes())
    )
}

fn build_agent() -> ureq::Agent {
    crate::net::build_agent_with_ua(
        8,
        20,
        &format!("DesktopOrganizer/{}", do_core::app_info::VERSION),
    )
}

pub fn test_connection(cfg: &WebDavCfg) -> Result<String> {
    let uri = build_dir_uri(&cfg.url, &cfg.remote_dir)?;
    let agent = build_agent();
    let resp = agent
        .request("PROPFIND", &uri)
        .set("Authorization", &auth_header(cfg))
        .set("Depth", "0")
        .set("Content-Type", "application/xml; charset=utf-8")
        .send_string(PROPFIND_BODY);

    match resp {
        Ok(r) => {
            let status = r.status();
            if status == 207 || (200..300).contains(&status) {
                Ok(format!("连接成功（HTTP {}）", status))
            } else {
                bail!("服务器返回状态码 {}", status)
            }
        }
        Err(ureq::Error::Status(code, _)) => {
            if code == 404 {
                Ok("连接成功（远端目录尚未创建，同步时会自动尝试上传）".to_string())
            } else {
                bail!("连接失败（HTTP {}）", code)
            }
        }
        Err(e) => bail!("连接失败：{}", e),
    }
}

pub fn sync(
    cfg: &mut WebDavCfg,
    force_upload: bool,
    force_download: bool,
    upload_only: bool,
) -> Result<String> {
    let file_uri = build_file_uri(&cfg.url, &cfg.remote_dir)?;
    let auth = auth_header(cfg);
    let agent = build_agent();

    let mut remote_pkg: Option<SyncPackage> = None;
    if !upload_only && !force_upload {
        match agent.get(&file_uri).set("Authorization", &auth).call() {
            Ok(r) if (200..300).contains(&r.status()) => {
                let mut text = String::new();
                r.into_reader().take(16 * 1024 * 1024).read_to_string(&mut text)?;
                if let Ok(pkg) = serde_json::from_str::<SyncPackage>(&text) {
                    remote_pkg = Some(pkg);
                }
            }
            Ok(_) => {}
            Err(ureq::Error::Status(404, _)) => {}
            Err(e) => bail!("下载远端便条失败：{}", e),
        }
    }

    let local_updated = note_store::updated_utc();
    let should_download = if force_download {
        remote_pkg.is_some()
    } else if force_upload || upload_only {
        false
    } else if let Some(ref r) = remote_pkg {
        r.updated > local_updated
    } else {
        false
    };

    let action = if should_download {
        let pkg = remote_pkg.unwrap();
        let applied = note_store::apply_sync_package(&pkg, force_download)?;
        if applied {
            "已从云端更新本地便条".to_string()
        } else {
            "本地已是最新".to_string()
        }
    } else {
        let pkg = note_store::build_sync_package()?;
        let body = serde_json::to_string(&pkg)?;
        // Ensure parent dir via MKCOL if needed
        if let Ok(dir_uri) = build_dir_uri(&cfg.url, &cfg.remote_dir) {
            let _ = agent
                .request("MKCOL", &dir_uri)
                .set("Authorization", &auth)
                .call();
        }
        match agent
            .put(&file_uri)
            .set("Authorization", &auth)
            .set("Content-Type", "application/json; charset=utf-8")
            .send_string(&body)
        {
            Ok(_) => "已上传便条到云端".to_string(),
            Err(e) => bail!("上传便条失败：{}", e),
        }
    };

    cfg.last_sync = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    Ok(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{city_table, holiday, lunar};
    use chrono::NaiveDate;

    #[test]
    fn webdav_uri_joining() {
        let u1 = build_file_uri("https://dav.jianguoyun.com/dav", "DesktopOrganizer").unwrap();
        assert_eq!(u1, "https://dav.jianguoyun.com/dav/DesktopOrganizer/desktop-organizer-notes.json");
        let u2 = build_file_uri("https://nas.local/webdav/", "/MyDir/").unwrap();
        assert_eq!(u2, "https://nas.local/webdav/MyDir/desktop-organizer-notes.json");
        assert!(build_file_uri("ftp://bad.host", "dir").is_err());
    }

    #[test]
    fn lunar_city_and_holiday_tables() {
        assert_eq!(city_table::CITY_TABLE.len(), 287);
        assert!(city_table::find_by_code("101010100").is_some());
        let d = NaiveDate::from_ymd_opt(2026, 2, 17).unwrap();
        let l = lunar::get(d);
        assert_eq!(l.month, 1);
        assert_eq!(l.day, 1);
        assert_eq!(l.animal, "马");
        let h = holiday::get(NaiveDate::from_ymd_opt(2026, 10, 1).unwrap()).unwrap();
        assert_eq!(h.kind, holiday::HolidayKind::Rest);
        assert!(h.statutory);
    }
}
