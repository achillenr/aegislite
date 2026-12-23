use url::Url;

const TRACKING_EXACT_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "gbraid",
    "wbraid",
    "yclid",
    "ysclid",
    "mc_eid",
    "mc_cid",
    "igshid",
    "si",
    "ref_src",
    "ref_url",
    "spm",
    "_hsenc",
    "_hsmi",
    "mkt_tok",
    "oly_enc_id",
    "oly_anon_id",
    "vero_id",
    "wickedid",
    "msclkid",
    "fb_action_ids",
    "fb_action_types",
    "fb_source",
    "twclid",
    "ttclid",
    "li_fat_id",
    "_ga",
    "_gl",
];

fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_") || TRACKING_EXACT_PARAMS.iter().any(|&p| p == lower)
}

/// Removes tracking query parameters from `raw_url`.
/// Returns `Some(cleaned)` only when at least one tracking parameter was stripped.
pub fn clean_tracking_params(raw_url: &str) -> Option<String> {
    let mut parsed = Url::parse(raw_url).ok()?;
    parsed.query()?;

    let kept: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| !is_tracking_param(k))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let original_count = parsed.query_pairs().count();
    if kept.len() == original_count {
        return None;
    }

    if kept.is_empty() {
        parsed.set_query(None);
    } else {
        let mut ser = parsed.query_pairs_mut();
        ser.clear();
        for (k, v) in kept {
            ser.append_pair(&k, &v);
        }
    }

    Some(parsed.into())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn strips_trackers_while_keeping_legitimate_params_and_fragment() {
        let dirty = "https://www.youtube.com/watch?v=abc123&t=42&si=track99&utm_source=x&fbclid=zzz#section";
        let cleaned = clean_tracking_params(dirty).expect("should clean url");
        assert_eq!(
            cleaned,
            "https://www.youtube.com/watch?v=abc123&t=42#section"
        );
    }

    #[test]
    fn returns_none_when_no_tracking_params_present() {
        assert_eq!(
            clean_tracking_params("https://example.org/video?id=42&lang=fr"),
            None
        );
    }
}
