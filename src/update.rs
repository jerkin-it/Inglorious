//! One-time update check against the latest GitHub release, and its on/off setting.
//!
//! Uses the `curl.exe` that ships with Windows 10 and later, so no HTTP library is needed.
//! Nothing is downloaded or installed: finding a newer version only adds a tray menu item
//! that opens the release page.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const API: &str = "https://api.github.com/repos/jerkin-it/Inglorious/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/jerkin-it/Inglorious/releases/tag/";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn settings_file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Inglorious").join("app.txt"))
}

/// On unless the setting file says `update_check off`.
pub fn check_enabled() -> bool {
    let text = settings_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    !text.lines().any(|l| l.trim() == "update_check off")
}

pub fn set_check_enabled(on: bool) -> std::io::Result<()> {
    let path = settings_file().ok_or_else(|| std::io::Error::other("cannot determine settings directory"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, if on { "update_check on\n" } else { "update_check off\n" })
}

fn parse_version(v: &str) -> Option<Vec<u32>> {
    v.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect()
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

/// The tag in a GitHub "latest release" reply, if it looks like a version.
fn tag_name(json: &str) -> Option<String> {
    let rest = &json[json.find("\"tag_name\"")? + "\"tag_name\"".len()..];
    let rest = rest[rest.find('"')? + 1..].to_string();
    let tag = rest[..rest.find('"')?].to_string();
    parse_version(&tag).map(|_| tag)
}

/// `Some((tag, page))` when the latest release is newer than this build. Any failure
/// (offline, rate limited, no curl) is treated as "nothing to report".
pub fn newer_release() -> Option<(String, String)> {
    let out = Command::new("curl.exe")
        .args(["-s", "-m", "10", "-H", "User-Agent: Inglorious", "-H", "Accept: application/vnd.github+json", API])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let tag = tag_name(&String::from_utf8_lossy(&out.stdout))?;
    is_newer(&tag, env!("CARGO_PKG_VERSION")).then(|| {
        let page = format!("{RELEASE_PAGE}{tag}");
        (tag, page)
    })
}

pub fn open_page(url: &str) {
    if url.starts_with(RELEASE_PAGE) {
        let _ = Command::new("explorer.exe").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.6.1", "0.6.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(!is_newer("v0.6.0", "0.6.0"));
        assert!(!is_newer("v0.5.0", "0.6.0"));
        assert!(!is_newer("nightly", "0.6.0"));
    }

    #[test]
    fn tag_from_json() {
        assert_eq!(tag_name(r#"{"url":"x","tag_name": "v0.7.0","name":"y"}"#).as_deref(), Some("v0.7.0"));
        assert_eq!(tag_name(r#"{"message":"rate limit"}"#), None);
        assert_eq!(tag_name(r#"{"tag_name":"v1\" --evil"}"#), None);
    }
}
