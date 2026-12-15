//! The running version and the update check: the newest nuff-pulse release
//! on GitHub (tags `apps/nuff-pulse/v<version>`, drafts and pre-releases
//! left out), fetched with the system's `curl` (built into Windows 10 1803+
//! and macOS), so the widget carries no TLS library of its own. Nothing is
//! downloaded or installed: the UI only links to the release.

use serde_json::Value;

/// The version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The releases of the repository nuff-pulse is released from, newest first.
pub const RELEASES_API: &str =
    "https://api.github.com/repos/filip-be/nuff-plugin/releases?per_page=100";
/// Links the UI may open: release pages and their downloads.
pub const RELEASES_PAGE: &str = "https://github.com/filip-be/nuff-plugin/releases/";
pub const TAG_PREFIX: &str = "apps/nuff-pulse/v";
/// How often a running widget checks again.
pub const CHECK_EVERY: f64 = 24.0 * 3600.0;

/// The zip of this OS in a release, as CI names it.
const ASSET_SUFFIX: &str = if cfg!(target_os = "macos") {
    "-macos-universal.zip"
} else {
    "-windows-x64.zip"
};

/// `1.4.0` as numbers; `None` for anything else (`1.4`, `1.4.0-rc1`).
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.trim().split('.');
    let v = (
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    );
    it.next().is_none().then_some(v)
}

/// `a` is a later version than `b`; false when either does not parse.
pub fn is_newer(a: &str, b: &str) -> bool {
    matches!((parse_version(a), parse_version(b)), (Some(a), Some(b)) if a > b)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    /// The release page (notes and every download).
    pub page: String,
    /// The zip for this OS; the release page when the release has none.
    pub download: String,
    /// `12 Dec 2026`, from `published_at`.
    pub published: Option<String>,
}

/// `2026-12-12T08:00:00Z` → `12 Dec 2026`.
fn day(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let y: u32 = iso.get(0..4)?.parse().ok()?;
    let m: usize = iso.get(5..7)?.parse().ok()?;
    let d: u32 = iso.get(8..10)?.parse().ok()?;
    Some(format!("{d} {} {y}", MONTHS.get(m.checked_sub(1)?)?))
}

/// A link the UI may open: a page or download under `RELEASES_PAGE`.
pub fn is_release_link(url: &str) -> bool {
    url.starts_with(RELEASES_PAGE)
        && !url.contains("..")
        && !url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

/// The newest nuff-pulse release in a GitHub releases list; `None` when the
/// list has none. Errors when the text is not a releases list.
pub fn parse_releases(text: &str) -> Result<Option<Release>, String> {
    let v: Value = serde_json::from_str(text).map_err(|_| "GitHub sent an unexpected answer")?;
    let Some(list) = v.as_array() else {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(if msg.is_empty() {
            "GitHub sent an unexpected answer".into()
        } else {
            format!("GitHub: {}", crate::util::short(msg, 80))
        });
    };
    let mut best: Option<((u64, u64, u64), Release)> = None;
    for r in list {
        let flag = |k: &str| r.get(k).and_then(Value::as_bool).unwrap_or(false);
        if flag("draft") || flag("prerelease") {
            continue;
        }
        let Some(version) = r
            .get("tag_name")
            .and_then(Value::as_str)
            .and_then(|t| t.strip_prefix(TAG_PREFIX))
        else {
            continue;
        };
        let Some(num) = parse_version(version) else {
            continue;
        };
        if best.as_ref().is_some_and(|(b, _)| *b >= num) {
            continue;
        }
        let page = r
            .get("html_url")
            .and_then(Value::as_str)
            .filter(|u| is_release_link(u))
            .map(String::from)
            .unwrap_or_else(|| format!("{RELEASES_PAGE}tag/{TAG_PREFIX}{version}"));
        let zip = format!("nuff-pulse-{version}{ASSET_SUFFIX}");
        let download = r
            .get("assets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|a| a.get("name").and_then(Value::as_str) == Some(zip.as_str()))
            .filter_map(|a| a.get("browser_download_url").and_then(Value::as_str))
            .find(|u| is_release_link(u))
            .map_or_else(|| page.clone(), String::from);
        let published = r.get("published_at").and_then(Value::as_str).and_then(day);
        best = Some((
            num,
            Release {
                version: version.to_string(),
                page,
                download,
                published,
            },
        ));
    }
    Ok(best.map(|(_, r)| r))
}

/// The `curl` to run: the one Windows ships in System32 (not one found on
/// PATH first), `/usr/bin/curl` on macOS.
fn curl() -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let exe = std::path::Path::new(&root).join(r"System32\curl.exe");
        let mut cmd = std::process::Command::new(exe);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/curl")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::process::Command::new("curl")
    }
}

/// Asks GitHub for the newest release. Blocks for up to 30 s.
pub fn check() -> Result<Option<Release>, String> {
    let out = curl()
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            "30",
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
            &format!("nuff-pulse/{VERSION}"),
            RELEASES_API,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|_| "curl could not be started".to_string())?;
    if !out.status.success() {
        return Err("could not reach GitHub (offline?)".into());
    }
    parse_releases(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("1.4.0"), Some((1, 4, 0)));
        assert_eq!(parse_version("1.10.2"), Some((1, 10, 2)));
        assert_eq!(parse_version("1.4"), None);
        assert_eq!(parse_version("1.4.0-rc1"), None);
        assert_eq!(parse_version("1.4.0.1"), None);
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(is_newer("2.0.0", "1.99.99"));
        assert!(!is_newer("1.4.0", "1.4.0"));
        assert!(!is_newer("1.3.9", "1.4.0"));
        assert!(!is_newer("junk", "1.4.0"));
        assert!(parse_version(VERSION).is_some());
    }

    #[test]
    fn days() {
        assert_eq!(day("2026-12-02T08:00:00Z").as_deref(), Some("2 Dec 2026"));
        assert_eq!(day("2026-00-02T08:00:00Z"), None);
        assert_eq!(day("x"), None);
    }

    fn rel(tag: &str, draft: bool, pre: bool) -> String {
        format!(
            r#"{{"tag_name":"{tag}","draft":{draft},"prerelease":{pre},
            "html_url":"https://github.com/filip-be/nuff-plugin/releases/tag/{tag}",
            "published_at":"2026-12-12T08:00:00Z",
            "assets":[
              {{"name":"nuff-pulse-X-windows-x64.zip","browser_download_url":"https://github.com/filip-be/nuff-plugin/releases/download/{tag}/w.zip"}},
              {{"name":"nuff-pulse-X-macos-universal.zip","browser_download_url":"https://github.com/filip-be/nuff-plugin/releases/download/{tag}/m.zip"}}]}}"#
        )
        .replace("nuff-pulse-X", &format!("nuff-pulse-{}", tag.rsplit('v').next().unwrap()))
    }

    #[test]
    fn newest_nuff_pulse_release() {
        let text = format!(
            "[{},{},{},{},{},{}]",
            rel("apps/nuff-pulse/v1.7.0", true, false),
            rel("apps/nuff-pulse/v1.8.0", false, true),
            rel("apps/other/v9.0.0", false, false),
            rel("apps/nuff-pulse/v1.5.0", false, false),
            rel("apps/nuff-pulse/v1.6.0", false, false),
            rel("apps/nuff-pulse/v1.6", false, false),
        );
        let r = parse_releases(&text).unwrap().unwrap();
        assert_eq!(r.version, "1.6.0");
        assert_eq!(
            r.page,
            "https://github.com/filip-be/nuff-plugin/releases/tag/apps/nuff-pulse/v1.6.0"
        );
        let zip = if cfg!(target_os = "macos") {
            "m.zip"
        } else {
            "w.zip"
        };
        assert!(
            r.download.ends_with(&format!("v1.6.0/{zip}")),
            "{}",
            r.download
        );
        assert_eq!(r.published.as_deref(), Some("12 Dec 2026"));
    }

    #[test]
    fn no_release_and_errors() {
        assert_eq!(parse_releases("[]").unwrap(), None);
        assert_eq!(
            parse_releases(r#"{"message":"API rate limit exceeded for 1.2.3.4."}"#).unwrap_err(),
            "GitHub: API rate limit exceeded for 1.2.3.4."
        );
        assert!(parse_releases("<html>").is_err());
    }

    #[test]
    fn foreign_links_fall_back_to_the_release_page() {
        let text = r#"[{"tag_name":"apps/nuff-pulse/v2.0.0","html_url":"https://evil.example/x",
            "assets":[{"name":"nuff-pulse-2.0.0-windows-x64.zip","browser_download_url":"https://evil.example/w.zip"},
                      {"name":"nuff-pulse-2.0.0-macos-universal.zip","browser_download_url":"https://evil.example/m.zip"}]}]"#;
        let r = parse_releases(text).unwrap().unwrap();
        let page = "https://github.com/filip-be/nuff-plugin/releases/tag/apps/nuff-pulse/v2.0.0";
        assert_eq!(r.page, page);
        assert_eq!(r.download, page);
        assert_eq!(r.published, None);
        assert!(!is_release_link(
            "https://github.com/filip-be/nuff-plugin/releases/../x"
        ));
        assert!(!is_release_link(
            "https://github.com/filip-be/nuff-plugin/releases/a b"
        ));
        assert!(!is_release_link(
            "https://github.com/filip-be/other/releases/"
        ));
    }
}
