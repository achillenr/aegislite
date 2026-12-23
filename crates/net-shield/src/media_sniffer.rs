use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaFormat {
    Mp4,
    Mkv,
    Avi,
    Webm,
    Mov,
    Ts,
    Flv,
    Hls,
    Dash,
}

impl MediaFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::Avi => "AVI",
            Self::Webm => "WebM",
            Self::Mov => "MOV",
            Self::Ts => "MPEG-TS",
            Self::Flv => "FLV",
            Self::Hls => "HLS",
            Self::Dash => "DASH",
        }
    }
}

/// Detects container/stream format from a URL or file path extension.
pub fn detect_media_from_url(raw_url: &str) -> Option<MediaFormat> {
    let path_part = raw_url.split(['?', '#']).next().unwrap_or(raw_url);
    let lower = path_part.to_ascii_lowercase();

    if lower.ends_with(".m3u8") {
        Some(MediaFormat::Hls)
    } else if lower.ends_with(".mpd") {
        Some(MediaFormat::Dash)
    } else if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        Some(MediaFormat::Mp4)
    } else if lower.ends_with(".mkv") {
        Some(MediaFormat::Mkv)
    } else if lower.ends_with(".avi") {
        Some(MediaFormat::Avi)
    } else if lower.ends_with(".webm") {
        Some(MediaFormat::Webm)
    } else if lower.ends_with(".mov") {
        Some(MediaFormat::Mov)
    } else if lower.ends_with(".ts") {
        Some(MediaFormat::Ts)
    } else if lower.ends_with(".flv") {
        Some(MediaFormat::Flv)
    } else {
        None
    }
}

/// Detects media format from an HTTP `Content-Type` header.
pub fn detect_media_from_content_type(content_type: &str) -> Option<MediaFormat> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();

    match mime.as_str() {
        "application/vnd.apple.mpegurl" | "application/x-mpegurl" => Some(MediaFormat::Hls),
        "application/dash+xml" => Some(MediaFormat::Dash),
        "video/mp4" => Some(MediaFormat::Mp4),
        "video/x-matroska" => Some(MediaFormat::Mkv),
        "video/x-msvideo" | "video/avi" => Some(MediaFormat::Avi),
        "video/webm" => Some(MediaFormat::Webm),
        "video/quicktime" => Some(MediaFormat::Mov),
        "video/mp2t" => Some(MediaFormat::Ts),
        "video/x-flv" => Some(MediaFormat::Flv),
        _ => None,
    }
}

/// Returns `true` when navigating directly to `raw_url` represents a direct media file/manifest.
pub fn is_direct_media_url(raw_url: &str) -> bool {
    detect_media_from_url(raw_url).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_supported_video_formats_and_manifests() {
        assert_eq!(
            detect_media_from_url("https://cdn.site/movie.mp4?t=1"),
            Some(MediaFormat::Mp4)
        );
        assert_eq!(
            detect_media_from_url("C:\\Users\\demo\\clip.mkv"),
            Some(MediaFormat::Mkv)
        );
        assert_eq!(
            detect_media_from_url("https://cdn.site/old.avi"),
            Some(MediaFormat::Avi)
        );
        assert_eq!(
            detect_media_from_url("https://cdn.site/av1.webm"),
            Some(MediaFormat::Webm)
        );
        assert_eq!(
            detect_media_from_url("https://cdn.site/live/index.m3u8"),
            Some(MediaFormat::Hls)
        );
        assert_eq!(
            detect_media_from_url("https://cdn.site/manifest.mpd"),
            Some(MediaFormat::Dash)
        );
        assert_eq!(
            detect_media_from_content_type("application/vnd.apple.mpegurl; charset=utf-8"),
            Some(MediaFormat::Hls)
        );
        assert_eq!(
            detect_media_from_content_type("application/dash+xml"),
            Some(MediaFormat::Dash)
        );
    }
}
