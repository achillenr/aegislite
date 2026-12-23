CARGO ?= cargo
PWSH  ?= powershell -NoProfile -ExecutionPolicy Bypass

.DEFAULT_GOAL := help
.PHONY: help deps deps-all build run run-ephemeral test test-all check lint fmt bench clean

help: ## Affiche les commandes disponibles
	@echo "AegisLite - Commandes disponibles :"
	@echo "  make deps           Telecharge libmpv-2.dll dans vendor/mpv/"
	@echo "  make deps-all       Telecharge libmpv-2.dll et ffmpeg (pour les benchmarks video)"
	@echo "  make build          Compile le binaire release (target/release/aegislite.exe)"
	@echo "  make run            Compile et lance le navigateur en release"
	@echo "  make run-ephemeral  Lance une session amnesique purgee a la fermeture"
	@echo "  make test           Execute les 36 tests unitaires hors-ligne"
	@echo "  make test-all       Execute tous les tests y compris libmpv et DoH en ligne"
	@echo "  make check          Verifie la compilation des 9 crates"
	@echo "  make lint           Lance cargo clippy sur le workspace"
	@echo "  make fmt            Verifie le formatage Rust (cargo fmt --check)"
	@echo "  make bench          Execute l'audit et les benchmarks (necessite deps-all + build)"
	@echo "  make clean          Supprime target/"

deps:
	$(PWSH) -File scripts/fetch-deps.ps1 -SkipFfmpeg

deps-all:
	$(PWSH) -File scripts/fetch-deps.ps1

build:
	$(CARGO) build --release

run:
	$(CARGO) run --release -p app

run-ephemeral:
	$(CARGO) run --release -p app -- --ephemeral

test:
	$(CARGO) test --workspace

test-all:
	$(CARGO) test --workspace -- --include-ignored

check:
	$(CARGO) check --workspace --all-targets

lint:
	$(CARGO) clippy --workspace --all-targets

fmt:
	$(CARGO) fmt --all -- --check

bench:
	$(PWSH) -File scripts/benchmark_and_audit.ps1

clean:
	$(CARGO) clean
