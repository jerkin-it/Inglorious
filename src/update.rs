//! One-time update check against the latest GitHub release, and its on/off setting.
//!
//! Uses the system `curl` (ships with Windows 10+ and every desktop Linux), so no HTTP
//! library is needed.
//! Nothing is downloaded or installed: finding a newer version only adds a tray menu item
//! that opens the release page.

use crate::platform;
use std::path::PathBuf;

const API: &str = "https://api.github.com/repos/jerkin-it/Inglorious/releases/latest";
const RELEASE_PAGE: &str = "https://github.com/jerkin-it/Inglorious/releases/tag/";

fn settings_file() -> Option<PathBuf> {
    Some(inglorious::config_dir()?.join("app.txt"))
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

/// `v0.7.0` or `v0.7.0rc` / `v0.7.0-rc.1`: the numbers, and whether it's a final release.
fn parse_version(v: &str) -> Option<(Vec<u32>, bool)> {
    let v = v.trim().trim_start_matches('v');
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let (numbers, suffix) = v.split_at(end);
    if !suffix.is_empty() {
        let tag = suffix.strip_prefix('-').unwrap_or(suffix);
        let number = ["alpha", "beta", "rc"].iter().find_map(|p| tag.strip_prefix(p))?;
        if !number.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
    }
    let numbers = numbers.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    Some((numbers, suffix.is_empty()))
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
    let out = platform::curl()
        .args(["-s", "-m", "10", "-H", "User-Agent: Inglorious", "-H", "Accept: application/vnd.github+json", API])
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
        platform::open_url(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_version_matches() {
        let iss = include_str!("../inglorious.iss");
        let v = env!("CARGO_PKG_VERSION");
        assert!(iss.lines().any(|l| l.trim() == format!("AppVersion={v}")), "update inglorious.iss to {v}");
        assert!(iss.contains(&format!("Inglorious-Setup-{v}-x64")), "update inglorious.iss to {v}");
    }

    #[test]
    fn versions() {
        assert!(is_newer("v0.6.1", "0.6.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(!is_newer("v0.6.0", "0.6.0"));
        assert!(!is_newer("v0.5.0", "0.6.0"));
        assert!(!is_newer("nightly", "0.6.0"));
        assert!(is_newer("v0.7.0", "0.7.0-rc"));
        assert!(is_newer("v0.7.0rc", "0.6.2"));
        assert!(!is_newer("v0.7.0rc", "0.7.0-rc"));
        assert!(!is_newer("v0.6.2", "0.7.0-rc"));
    }

    #[test]
    fn tag_from_json() {
        assert_eq!(tag_name(r#"{"url":"x","tag_name": "v0.7.0","name":"y"}"#).as_deref(), Some("v0.7.0"));
        assert_eq!(tag_name(r#"{"message":"rate limit"}"#), None);
        assert_eq!(tag_name(r#"{"tag_name":"v1\" --evil"}"#), None);
    }
}
