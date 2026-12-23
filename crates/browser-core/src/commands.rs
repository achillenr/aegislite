use crate::config::SearchEngine;
use crate::tab::InternalPage;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickCommand {
    ShowRamMonitor,
    ClearSession,
    HibernateInactive,
    ToggleShield,
    OpenVideoPicker,
    OpenVideoTarget(String),
    GoHome,
    OpenSettings,
    ToggleBookmark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressAction {
    Navigate(String),
    OpenInternal(InternalPage),
    OpenVideo(String),
    Command(QuickCommand),
}

const VIDEO_EXTENSIONS: &[&str] = &[
    ".mp4", ".mkv", ".avi", ".webm", ".mov", ".flv", ".ts", ".m4v", ".m3u8", ".mpd",
];

pub fn has_video_extension(input: &str) -> bool {
    let lower = input
        .split(['?', '#'])
        .next()
        .unwrap_or(input)
        .to_ascii_lowercase();
    VIDEO_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Parses omnibox user input into an actionable navigation, native video playback, search, or command.
pub fn parse_address_input(
    raw: &str,
    search_engine: &SearchEngine,
    https_only: bool,
) -> Option<AddressAction> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }

    // Quick slash/colon commands
    if let Some(cmd) = trimmed.strip_prefix(':') {
        let mut parts = cmd.trim().splitn(2, char::is_whitespace);
        let verb = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg = parts.next().map(str::trim).unwrap_or("");
        return Some(match verb.as_str() {
            "ram" | "mem" => AddressAction::Command(QuickCommand::ShowRamMonitor),
            "clear" | "purge" => AddressAction::Command(QuickCommand::ClearSession),
            "hibernate" | "hib" => AddressAction::Command(QuickCommand::HibernateInactive),
            "shield" => AddressAction::Command(QuickCommand::ToggleShield),
            "home" => AddressAction::Command(QuickCommand::GoHome),
            "settings" => AddressAction::Command(QuickCommand::OpenSettings),
            "bookmark" | "bm" => AddressAction::Command(QuickCommand::ToggleBookmark),
            "video" | "mpv" => {
                if arg.is_empty() {
                    AddressAction::Command(QuickCommand::OpenVideoPicker)
                } else {
                    AddressAction::Command(QuickCommand::OpenVideoTarget(arg.to_string()))
                }
            }
            _ => AddressAction::Navigate(search_engine.search_url(trimmed)),
        });
    }

    // Internal routes
    if trimmed.eq_ignore_ascii_case("aegis://home") {
        return Some(AddressAction::OpenInternal(InternalPage::Home));
    }
    if trimmed.eq_ignore_ascii_case("aegis://settings") {
        return Some(AddressAction::OpenInternal(InternalPage::Settings));
    }

    // Local Windows file path or file:// URL
    if trimmed.to_ascii_lowercase().starts_with("file://") {
        let decoded_path = url::Url::parse(trimmed)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| {
                trimmed
                    .strip_prefix("file:///")
                    .map(|p| p.replace('/', "\\"))
            });
        if let Some(local_path) = decoded_path
            && has_video_extension(&local_path)
        {
            return Some(AddressAction::OpenVideo(local_path));
        }
        return Some(AddressAction::Navigate(trimmed.to_string()));
    }
    if Path::new(trimmed).is_absolute() || trimmed.starts_with("\\\\") {
        if has_video_extension(trimmed) {
            return Some(AddressAction::OpenVideo(trimmed.to_string()));
        }
        let normalized = trimmed.replace('\\', "/");
        return Some(AddressAction::Navigate(format!("file:///{normalized}")));
    }

    // Explicit scheme URL
    if let Some(scheme_pos) = trimmed.find("://") {
        let scheme = &trimmed[..scheme_pos];
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            if has_video_extension(trimmed) {
                return Some(AddressAction::OpenVideo(trimmed.to_string()));
            }
            return Some(AddressAction::Navigate(trimmed.to_string()));
        }
    }

    // Bare host/domain heuristic (contains dot without spaces, or localhost/loopback)
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let is_localhost = lower_trimmed == "localhost"
        || lower_trimmed.starts_with("localhost:")
        || lower_trimmed.starts_with("localhost/")
        || trimmed == "127.0.0.1"
        || trimmed.starts_with("127.0.0.1:")
        || trimmed.starts_with("127.0.0.1/")
        || trimmed == "[::1]"
        || trimmed.starts_with("[::1]:")
        || trimmed.starts_with("[::1]/");

    let host_part = trimmed.split('/').next().unwrap_or(trimmed);
    let host_only = host_part.split(':').next().unwrap_or(host_part);
    let valid_dotted_host = !trimmed.contains(char::is_whitespace)
        && host_only.contains('.')
        && !host_only.starts_with('.')
        && !host_only.ends_with('.')
        && !host_only.contains("..")
        && host_only.rsplit_once('.').is_some_and(|(_, tld)| {
            // Allow IPv4 literals or non-numeric TLDs (avoid treating "3.14" as a URL)
            host_only.parse::<std::net::Ipv4Addr>().is_ok()
                || tld.chars().any(|c| c.is_ascii_alphabetic())
        });
    let looks_like_host = is_localhost || valid_dotted_host;

    if looks_like_host {
        let scheme = if is_localhost || !https_only {
            "http"
        } else {
            "https"
        };
        let candidate = format!("{scheme}://{trimmed}");
        if has_video_extension(&candidate) {
            return Some(AddressAction::OpenVideo(candidate));
        }
        return Some(AddressAction::Navigate(candidate));
    }

    Some(AddressAction::Navigate(search_engine.search_url(trimmed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls_local_videos_commands_and_searches() {
        let engine = SearchEngine::DuckDuckGo;

        assert_eq!(
            parse_address_input(":ram", &engine, true),
            Some(AddressAction::Command(QuickCommand::ShowRamMonitor))
        );
        assert_eq!(
            parse_address_input(":video C:\\movies\\test.mkv", &engine, true),
            Some(AddressAction::Command(QuickCommand::OpenVideoTarget(
                "C:\\movies\\test.mkv".to_string()
            )))
        );
        assert_eq!(
            parse_address_input("C:\\videos\\clip.mp4", &engine, true),
            Some(AddressAction::OpenVideo("C:\\videos\\clip.mp4".to_string()))
        );
        assert_eq!(
            parse_address_input(
                "https://cdn.example.com/live/index.m3u8?token=abc",
                &engine,
                true
            ),
            Some(AddressAction::OpenVideo(
                "https://cdn.example.com/live/index.m3u8?token=abc".to_string()
            ))
        );
        assert_eq!(
            parse_address_input("example.org", &engine, true),
            Some(AddressAction::Navigate("https://example.org".to_string()))
        );
        assert_eq!(
            parse_address_input("127.0.0.1:8080/test.html", &engine, true),
            Some(AddressAction::Navigate(
                "http://127.0.0.1:8080/test.html".to_string()
            ))
        );
        assert_eq!(
            parse_address_input("rust browser architecture", &engine, true),
            Some(AddressAction::Navigate(
                "https://duckduckgo.com/?q=rust+browser+architecture".to_string()
            ))
        );
        // Percent-encoded file:/// video URL must decode spaces for libmpv
        assert_eq!(
            parse_address_input("file:///C:/My%20Videos/clip.mp4", &engine, true),
            Some(AddressAction::OpenVideo(
                "C:\\My Videos\\clip.mp4".to_string()
            ))
        );
        // Spoofed 127.0.0.1 prefix must NOT be downgraded to HTTP
        assert_eq!(
            parse_address_input("127.0.0.1.evil.com", &engine, true),
            Some(AddressAction::Navigate(
                "https://127.0.0.1.evil.com".to_string()
            ))
        );
        // localhost/path and IPv6 loopback must navigate via http://
        assert_eq!(
            parse_address_input("localhost/api", &engine, true),
            Some(AddressAction::Navigate("http://localhost/api".to_string()))
        );
        assert_eq!(
            parse_address_input("[::1]:3000/app", &engine, true),
            Some(AddressAction::Navigate("http://[::1]:3000/app".to_string()))
        );
        // Dot-prefixed filenames and decimals should search instead of crafting broken URLs
        assert_eq!(
            parse_address_input(".gitignore", &engine, true),
            Some(AddressAction::Navigate(
                "https://duckduckgo.com/?q=.gitignore".to_string()
            ))
        );
        assert_eq!(
            parse_address_input("3.14", &engine, true),
            Some(AddressAction::Navigate(
                "https://duckduckgo.com/?q=3.14".to_string()
            ))
        );
    }
}
