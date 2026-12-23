# AegisLite

[![CI](https://github.com/achillenr/aegislite/actions/workflows/ci.yml/badge.svg)](https://github.com/achillenr/aegislite/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Navigateur Windows ultra-léger écrit en Rust (édition 2024, workspace de 9 crates avec `unsafe_code = "deny"`), axé sur la sobriété mémoire, la protection réseau/vie privée et la lecture vidéo native via `libmpv`.

## Fonctionnalités

- **Architecture modulaire 9 crates** : séparation stricte entre le cœur navigateur, l'abstraction moteur (`engine-api`), le backend WebView2, le bouclier réseau, la couche anti-fingerprinting, le lecteur `libmpv` et le shell Direct2D/Win32.
- **Bouclier réseau intégré (`net-shield`)** : proxy local bloquant la télémétrie et les domaines publicitaires (`adblock` avec cache binaire), nettoyage automatique des paramètres de suivi dans les URLs, DNS-over-HTTPS (Quad9) via `hickory-resolver` et détection de flux vidéo/manifestes (MP4, MKV, WebM, AVI, HLS, DASH).
- **Vie privée & sessions amnésiques (`privacy-guard`)** : mode `--ephemeral` avec purge automatique du profil à la fermeture et script anti-fingerprinting déterministe (Canvas, WebGL, hardware concurrency).
- **Sobriété mémoire (`browser-core`, `win-sys`)** : hibernation des onglets avec empreinte de snapshot inférieure à 1 Ko, allocateur `mimalloc`, réduction du Working Set Windows et confinement des processus enfants par Windows Job Objects.
- **Lecteur vidéo natif (`media-mpv`)** : chargement dynamique de `libmpv-2.dll` pour la lecture matérielle de fichiers locaux et flux HLS/DASH sans surcharger le moteur web.
- **Mode benchmark automatisé** : mesures JSON reproductibles (`idle`, `web`, `hibernation`, `video`) via CLI et script d'audit dédié.

## Architecture

```text
aegislite/
├── crates/
│   ├── app/              # Point d'entrée CLI, allocateur mimalloc, parsing des arguments
│   ├── browser-core/     # Gestion des onglets, hibernation, commandes URL, configuration TOML
│   ├── engine-api/       # Traits d'abstraction du moteur de rendu web
│   ├── engine-webview2/  # Implémentation Windows WebView2 (COM)
│   ├── net-shield/       # Proxy filtrant, adblock, nettoyeur d'URLs, DoH, media sniffer
│   ├── privacy-guard/    # Profils éphémères et protection anti-fingerprinting
│   ├── media-mpv/        # Wrapper dynamique libmpv (MP4, HEVC/MKV, AV1/WebM, HLS, DASH)
│   ├── win-sys/          # Job Objects Windows et suivi/trim mémoire
│   └── ui-shell/         # Interface Win32 / Direct2D / DirectWrite
├── scripts/
│   ├── fetch-deps.ps1          # Télécharge libmpv-2.dll (et ffmpeg pour les tests vidéo)
│   └── benchmark_and_audit.ps1 # Génère une matrice vidéo 6 formats et lance les benchmarks
├── Cargo.toml
└── Makefile
```

## Prérequis

- Windows 10 ou Windows 11 (x86-64) avec WebView2 Runtime
- Rust (toolchain édition 2024, `cargo`)
- 7-Zip (`C:\Program Files\7-Zip\7z.exe`) pour l'extraction automatique via `scripts/fetch-deps.ps1`

## Commandes

| Action | Via `Makefile` | Commande directe |
| :--- | :--- | :--- |
| Afficher l'aide | `make help` | — |
| Télécharger `libmpv-2.dll` | `make deps` | `powershell -File scripts/fetch-deps.ps1 -SkipFfmpeg` |
| Télécharger `libmpv` + `ffmpeg` | `make deps-all` | `powershell -File scripts/fetch-deps.ps1` |
| Compiler en release | `make build` | `cargo build --release` |
| Lancer le navigateur | `make run` | `cargo run --release -p app` |
| Lancer en session éphémère | `make run-ephemeral` | `cargo run --release -p app -- --ephemeral` |
| Tests unitaires hors-ligne (36) | `make test` | `cargo test --workspace` |
| Tests complets (avec `libmpv` & DoH) | `make test-all` | `cargo test --workspace -- --include-ignored` |
| Lint (`clippy`) | `make lint` | `cargo clippy --workspace --all-targets` |
| Benchmarks complets | `make bench` | `powershell -File scripts/benchmark_and_audit.ps1` |
| Nettoyer `target/` | `make clean` | `cargo clean` |

### Options CLI

```text
aegislite [OPTIONS] [URL_OR_VIDEO]
  --ephemeral              Session amnésique temporaire purgée à la fermeture
  --profile <dir>          Dossier de profil personnalisé
  --video <path|url>       Ouvre directement dans le lecteur natif libmpv
  --url <url>              Ouvre une URL initiale
  --benchmark-json <mode>  idle[:ms] | web:<url> | hibernation:<url> | video:<src>
  --benchmark-out <path>   Écrit le rapport JSON dans un fichier
```

## Licence

Distribué sous licence [MIT](LICENSE).
