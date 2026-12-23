use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

/// Built-in privacy & adblock rules active immediately offline with zero first-boot downloads.
const BUILTIN_RULES: &[&str] = &[
    "||doubleclick.net^",
    "||googlesyndication.com^",
    "||googleadservices.com^",
    "||google-analytics.com^",
    "||googletagmanager.com^",
    "||googletagservices.com^",
    "||adservice.google.com^",
    "||pagead2.googlesyndication.com^",
    "||connect.facebook.net/en_US/fbevents.js",
    "||connect.facebook.net/signals/",
    "||pixel.facebook.com^",
    "||ads-twitter.com^",
    "||analytics.twitter.com^",
    "||scorecardresearch.com^",
    "||quantserve.com^",
    "||taboola.com^",
    "||outbrain.com^",
    "||criteo.com^",
    "||criteo.net^",
    "||pubmatic.com^",
    "||rubiconproject.com^",
    "||openx.net^",
    "||adnxs.com^",
    "||casalemedia.com^",
    "||hotjar.com^",
    "||hotjar.io^",
    "||mixpanel.com^",
    "||api.segment.io^",
    "||cdn.segment.com^",
    "||clarity.ms^",
    "||bat.bing.com^",
    "||amazon-adsystem.com^",
    "||adroll.com^",
    "||advertising.com^",
    "||chartbeat.com^",
    "||newrelic.com^",
    "||nr-data.net^",
    "||sentry.io/api/",
    "||bugsnag.com^",
    "||appsflyer.com^",
    "||adjust.com^",
    "||branch.io^",
    "||omtrdc.net^",
    "||demdex.net^",
    "||krxd.net^",
    "||bluekai.com^",
    "||ads.yahoo.com^",
    "||gemini.yahoo.com^",
    "||mgid.com^",
    "||revcontent.com^",
    "||popads.net^",
    "||propellerads.com^",
    "||exoclick.com^",
    "||trafficjunky.net^",
    "||moatads.com^",
    "||doubleverify.com^",
    "||adsafeprotected.com^",
];

#[derive(Debug, Clone)]
pub struct AdblockCheck {
    pub blocked: bool,
    pub matched_rule: Option<String>,
}

pub struct AdblockShield {
    engine: OnceLock<RwLock<Engine>>,
    whitelisted_domains: RwLock<HashSet<String>>,
    rule_count: RwLock<usize>,
}

impl Default for AdblockShield {
    fn default() -> Self {
        Self::new()
    }
}

fn build_builtin_engine() -> Engine {
    let mut filter_set = FilterSet::new(false);
    filter_set.add_filter_list(BUILTIN_RULES.join("\n"), ParseOptions::default());
    Engine::new_with_filter_set(filter_set)
}

impl AdblockShield {
    pub fn new() -> Self {
        Self {
            engine: OnceLock::new(),
            whitelisted_domains: RwLock::new(HashSet::new()),
            rule_count: RwLock::new(BUILTIN_RULES.len()),
        }
    }

    fn engine_lock(&self) -> &RwLock<Engine> {
        self.engine.get_or_init(|| RwLock::new(build_builtin_engine()))
    }

    /// Loads local filter list `.txt` files or a precompiled `engine.dat` binary cache from `dir`.
    /// Automatically rebuilds `engine.dat` whenever any `.txt` file is newer than the cache.
    pub fn load_local_directory(&self, dir: &Path) -> std::io::Result<usize> {
        if !dir.exists() {
            return Ok(self.loaded_rule_count());
        }

        let mut txt_files: Vec<(std::path::PathBuf, Option<std::time::SystemTime>)> = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")) {
                let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
                txt_files.push((path, modified));
            }
        }
        txt_files.sort_by(|a, b| a.0.cmp(&b.0));

        let cache_file = dir.join("engine.dat");
        let cache_meta_file = dir.join("engine.meta");
        let cache_mtime = std::fs::metadata(&cache_file)
            .ok()
            .and_then(|m| m.modified().ok());
        let newest_txt_mtime = txt_files.iter().filter_map(|(_, m)| *m).max();

        // Build fingerprint of txt file paths + sizes so added/removed/modified files invalidate cache
        let mut cache_fresh = cache_file.exists();
        if let (Some(c_mt), Some(t_mt)) = (cache_mtime, newest_txt_mtime)
            && t_mt > c_mt
        {
            cache_fresh = false;
        }
        let expected_sig = format!(
            "builtin={};files={}",
            BUILTIN_RULES.len(),
            txt_files
                .iter()
                .map(|(p, _)| {
                    let len = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default();
                    format!("{name}:{len}")
                })
                .collect::<Vec<_>>()
                .join(",")
        );

        let cached_meta = std::fs::read_to_string(&cache_meta_file).ok();
        let cached_count = cached_meta.as_deref().and_then(|meta| {
            let mut lines = meta.lines();
            let sig = lines.next()?;
            let count = lines.next()?.parse::<usize>().ok()?;
            (sig == expected_sig).then_some(count)
        });

        if cache_fresh
            && let Some(rule_count) = cached_count
            && let Ok(bytes) = std::fs::read(&cache_file)
        {
            let mut eng = Engine::default();
            if eng.deserialize(&bytes).is_ok() {
                if let Ok(mut guard) = self.engine_lock().write() {
                    *guard = eng;
                }
                if let Ok(mut cnt) = self.rule_count.write() {
                    *cnt = rule_count;
                }
                return Ok(rule_count);
            }
        }

        let mut filter_set = FilterSet::new(false);
        let mut total_rules = BUILTIN_RULES.len();
        filter_set.add_filter_list(BUILTIN_RULES.join("\n"), ParseOptions::default());

        for (path, _) in &txt_files {
            if let Ok(content) = std::fs::read_to_string(path) {
                total_rules += content
                    .lines()
                    .filter(|l| {
                        let t = l.trim();
                        !t.is_empty() && !t.starts_with('!')
                    })
                    .count();
                filter_set.add_filter_list(content, ParseOptions::default());
            }
        }

        let engine = Engine::new_with_filter_set(filter_set);
        let serialized = engine.serialize();
        let _ = std::fs::write(&cache_file, serialized);
        let _ = std::fs::write(&cache_meta_file, format!("{expected_sig}\n{total_rules}\n"));

        if let Ok(mut guard) = self.engine_lock().write() {
            *guard = engine;
        }
        if let Ok(mut cnt) = self.rule_count.write() {
            *cnt = total_rules;
        }
        Ok(total_rules)
    }

    pub fn loaded_rule_count(&self) -> usize {
        self.rule_count
            .read()
            .map(|g| *g)
            .unwrap_or(BUILTIN_RULES.len())
    }

    pub fn set_domain_whitelisted(&self, domain: &str, whitelisted: bool) {
        if let Ok(mut wl) = self.whitelisted_domains.write() {
            let key = domain.to_ascii_lowercase();
            if whitelisted {
                wl.insert(key);
            } else {
                wl.remove(&key);
            }
        }
    }

    pub fn is_domain_whitelisted(&self, domain: &str) -> bool {
        self.whitelisted_domains
            .read()
            .is_ok_and(|wl| wl.contains(&domain.to_ascii_lowercase()))
    }

    pub fn check_request(&self, url: &str, source_url: &str, resource_type: &str) -> AdblockCheck {
        if let Ok(parsed_src) = url::Url::parse(source_url)
            && let Some(host) = parsed_src.host_str()
            && self.is_domain_whitelisted(host)
        {
            return AdblockCheck {
                blocked: false,
                matched_rule: None,
            };
        }

        let Ok(req) = Request::new(url, source_url, resource_type, "GET") else {
            return AdblockCheck {
                blocked: false,
                matched_rule: None,
            };
        };

        let Ok(engine) = self.engine_lock().read() else {
            return AdblockCheck {
                blocked: false,
                matched_rule: None,
            };
        };

        let res = engine.check_network_request(&req);
        AdblockCheck {
            blocked: res.should_block(),
            matched_rule: res.filter.map(|f| format!("{f:?}")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn adblock_blocks_ads_allows_normal_and_honors_whitelist() {
        let shield = AdblockShield::new();
        let ad = shield.check_request(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://example.org/article",
            "script",
        );
        assert!(ad.blocked);

        let clean = shield.check_request(
            "https://cdn.example.org/main.js",
            "https://example.org/article",
            "script",
        );
        assert!(!clean.blocked);

        shield.set_domain_whitelisted("example.org", true);
        let whitelisted = shield.check_request(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://example.org/article",
            "script",
        );
        assert!(!whitelisted.blocked);
    }

    #[test]
    fn binary_cache_serializes_and_loads_local_rules() {
        let dir = std::env::temp_dir().join("aegislite-adblock-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");
        std::fs::write(dir.join("custom.txt"), "||tracker.custom.test^\n").expect("write rules");

        let shield = AdblockShield::new();
        let count = shield.load_local_directory(&dir).expect("load dir");
        assert!(count > BUILTIN_RULES.len());
        assert!(dir.join("engine.dat").exists());
        assert!(
            shield
                .check_request(
                    "https://tracker.custom.test/pixel.gif",
                    "https://site.org/",
                    "image"
                )
                .blocked
        );

        let shield2 = AdblockShield::new();
        let cached_count = shield2
            .load_local_directory(&dir)
            .expect("load cached dat");
        assert_eq!(cached_count, count, "cached rule count must match original");
        assert_eq!(shield2.loaded_rule_count(), count);
        assert!(
            shield2
                .check_request(
                    "https://tracker.custom.test/pixel.gif",
                    "https://site.org/",
                    "image"
                )
                .blocked
        );

        // Adding a new filter file must invalidate the stale binary cache
        std::fs::write(dir.join("extra.txt"), "||brandnew.tracker.test^\n")
            .expect("write extra rules");
        let shield3 = AdblockShield::new();
        let updated_count = shield3
            .load_local_directory(&dir)
            .expect("rebuild cache when txt list changes");
        assert_eq!(updated_count, count + 1);
        assert!(
            shield3
                .check_request(
                    "https://brandnew.tracker.test/beacon.js",
                    "https://site.org/",
                    "script"
                )
                .blocked
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
