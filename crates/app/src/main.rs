#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use ui_shell::{BenchmarkMode, LaunchOptions, run_browser};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn print_usage() {
    println!(
        "AegisLite — Navigateur Windows ultra-léger & lecteur vidéo libmpv\n\
         Usage: aegislite [OPTIONS] [URL_OR_VIDEO]\n\
           --ephemeral              Session amnésique temporaire purgée à la fermeture\n\
           --profile <dir>          Dossier de profil personnalisé\n\
           --video <path|url>       Ouvre directement dans le lecteur natif libmpv\n\
           --url <url>              Ouvre une URL initiale\n\
           --benchmark-json <mode>  idle[:ms] | web:<url> | hibernation:<url> | video:<src>\n\
           --benchmark-out <path>   Écrit le rapport JSON dans un fichier"
    );
}

fn parse_benchmark_arg(spec: &str) -> Result<BenchmarkMode, String> {
    if spec == "idle" {
        return Ok(BenchmarkMode::Idle { duration_ms: 2000 });
    }
    if let Some(rest) = spec.strip_prefix("idle:") {
        let ms = rest
            .parse::<u64>()
            .map_err(|e| format!("Invalid idle duration '{rest}': {e}"))?;
        return Ok(BenchmarkMode::Idle { duration_ms: ms });
    }
    if let Some(rest) = spec.strip_prefix("web:") {
        return Ok(BenchmarkMode::Web {
            url: rest.to_string(),
            wait_ms: 2500,
        });
    }
    if let Some(rest) = spec.strip_prefix("hibernation:") {
        return Ok(BenchmarkMode::Hibernation {
            url: rest.to_string(),
            tab_count: 10,
        });
    }
    if let Some(rest) = spec.strip_prefix("video:") {
        return Ok(BenchmarkMode::Video {
            source: rest.to_string(),
            wait_ms: 1500,
        });
    }
    Err(format!("Unknown benchmark mode: {spec}"))
}

fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = LaunchOptions {
        initial_url: None,
        initial_video: None,
        ephemeral: false,
        profile_dir: None,
        benchmark: None,
    };
    let mut benchmark_out: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_usage();
                return;
            }
            "--ephemeral" => {
                opts.ephemeral = true;
            }
            "--profile" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    opts.profile_dir = Some(PathBuf::from(p));
                } else {
                    eprintln!("Missing value for --profile");
                    std::process::exit(2);
                }
            }
            "--video" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    opts.initial_video = Some(v.clone());
                } else {
                    eprintln!("Missing value for --video");
                    std::process::exit(2);
                }
            }
            "--url" => {
                i += 1;
                if let Some(u) = args.get(i) {
                    opts.initial_url = Some(u.clone());
                } else {
                    eprintln!("Missing value for --url");
                    std::process::exit(2);
                }
            }
            "--benchmark-json" => {
                i += 1;
                if let Some(spec) = args.get(i) {
                    match parse_benchmark_arg(spec) {
                        Ok(mode) => opts.benchmark = Some(mode),
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(2);
                        }
                    }
                } else {
                    eprintln!("Missing value for --benchmark-json");
                    std::process::exit(2);
                }
            }
            "--benchmark-out" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    benchmark_out = Some(PathBuf::from(p));
                } else {
                    eprintln!("Missing value for --benchmark-out");
                    std::process::exit(2);
                }
            }
            other if !other.starts_with('-') => {
                if browser_core_like_video(other) {
                    opts.initial_video = Some(other.to_string());
                } else {
                    opts.initial_url = Some(other.to_string());
                }
            }
            unknown => {
                tracing::warn!("Ignoring unknown CLI flag: {unknown}");
            }
        }
        i += 1;
    }

    match run_browser(opts) {
        Ok(Some(report)) => {
            if let Ok(json) = serde_json::to_string_pretty(&report) {
                if let Some(out_path) = benchmark_out {
                    let _ = std::fs::write(out_path, &json);
                }
                println!("{json}");
            }
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("AegisLite fatal error: {e}");
            std::process::exit(1);
        }
    }
}

fn browser_core_like_video(s: &str) -> bool {
    let lower = s.split(['?', '#']).next().unwrap_or(s).to_ascii_lowercase();
    [
        ".mp4", ".m4v", ".mkv", ".avi", ".webm", ".mov", ".flv", ".ts", ".m3u8", ".mpd",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_benchmark_cli_modes_and_rejects_invalid() {
        assert!(matches!(
            parse_benchmark_arg("idle"),
            Ok(BenchmarkMode::Idle { duration_ms: 2000 })
        ));
        assert!(matches!(
            parse_benchmark_arg("idle:500"),
            Ok(BenchmarkMode::Idle { duration_ms: 500 })
        ));
        assert!(matches!(
            parse_benchmark_arg("web:https://example.org"),
            Ok(BenchmarkMode::Web { .. })
        ));
        assert!(matches!(
            parse_benchmark_arg("hibernation:https://example.org"),
            Ok(BenchmarkMode::Hibernation { tab_count: 10, .. })
        ));
        assert!(matches!(
            parse_benchmark_arg("video:clip.mp4"),
            Ok(BenchmarkMode::Video { .. })
        ));
        assert!(parse_benchmark_arg("idle:notanumber").is_err());
        assert!(parse_benchmark_arg("unknown:mode").is_err());
    }

    #[test]
    fn detects_cli_video_targets_including_m4v_and_query_params() {
        assert!(browser_core_like_video("movie.mp4"));
        assert!(browser_core_like_video("clip.M4V"));
        assert!(browser_core_like_video(
            "https://cdn.example/live.m3u8?token=123"
        ));
        assert!(!browser_core_like_video("https://example.org/index.html"));
    }
}
