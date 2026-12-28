# Vellum Verification & Developer Harness
# Every recipe wraps plain cargo/tool commands so `just` remains optional.

set shell := ["bash", "-euo", "pipefail", "-c"]

# List available recipes
default:
    @just --list

# Fast inner-loop unit tests
test-fast:
    PROPTEST_CASES=64 cargo test --workspace --lib

# Required Rust gate: format, clippy (-D warnings), and full workspace tests
check:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace

# Run state-machine proptest & stateright model checks
test-models:
    PROPTEST_CASES=256 cargo test --workspace model

# Run vellum-render golden PNG & SVG sanitizer verification
verify-eink:
    cargo test -p vellum-render

# Intentionally accept updated golden PNGs (ONLY after visually inspecting diffs!)
golden-accept:
    @echo "Updating golden PNGs — visually inspect all changed PNGs before committing."
    UPDATE_GOLDENS=1 cargo test -p vellum-render

# Release-mode render latency check (< 25 ms local target; advisory on shared CI)
bench-render:
    cargo test -p vellum-render --release -- --ignored bench --nocapture

# Run bounded TLA+ TLC model checker when specs/tla/Scheduler.tla exists
tla:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! -f specs/tla/Scheduler.tla ]]; then
      echo "No specs/tla/Scheduler.tla yet — skipping TLC (introduced with Track A/C scheduler)."
      exit 0
    fi
    TLA_JAR="${TLA2TOOLS_JAR:-.artifacts/tla2tools.jar}"
    if [[ ! -f "$TLA_JAR" ]]; then
      mkdir -p "$(dirname "$TLA_JAR")"
      curl -fsSL "https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar" -o "$TLA_JAR"
    fi
    java -XX:+UseParallelGC -cp "$TLA_JAR" tlc2.TLC \
      -workers auto \
      -metadir .artifacts/tla-states \
      -config specs/tla/Scheduler.cfg \
      specs/tla/Scheduler.tla

# Full local verification suite
verify: check test-models verify-eink tla
