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

# Run state-machine proptest & stateright model checks (tests must include `model` in name/module)
test-models:
    #!/usr/bin/env bash
    set -euo pipefail
    list_out=$(cargo test --workspace model -- --list)
    count=$(printf '%s\n' "$list_out" | grep -c ': test$' || true)
    if [[ "$count" -eq 0 ]]; then
      echo "SKIPPED: 0 tests matched filter 'model' (pending Track A — report skipped, not passed)."
      exit 0
    fi
    PROPTEST_CASES=256 cargo test --workspace model

# Run vellum-render golden PNG & SVG sanitizer verification
verify-eink:
    #!/usr/bin/env bash
    set -euo pipefail
    list_out=$(cargo test -p vellum-render -- --list)
    count=$(printf '%s\n' "$list_out" | grep -c ': test$' || true)
    if [[ "$count" -eq 0 ]]; then
      echo "SKIPPED: 0 tests in vellum-render (pending Track B — report skipped, not passed)."
      exit 0
    fi
    cargo test -p vellum-render

# Intentionally accept updated golden PNGs (ONLY after visually inspecting target/eink-diff/*!)
golden-accept:
    @echo "Updating golden PNGs — visually inspect all changed PNGs before committing."
    UPDATE_GOLDENS=1 cargo test -p vellum-render

# Release-mode render latency check (tests must be `#[ignore]` and include `bench` in name; < 25 ms local target)
bench-render:
    #!/usr/bin/env bash
    set -euo pipefail
    list_out=$(cargo test -p vellum-render --release -- --ignored bench --list)
    count=$(printf '%s\n' "$list_out" | grep -c ': test$' || true)
    if [[ "$count" -eq 0 ]]; then
      echo "SKIPPED: 0 #[ignore] tests matched 'bench' in vellum-render (pending Track B)."
      exit 0
    fi
    cargo test -p vellum-render --release -- --ignored bench --nocapture

# Run bounded TLA+ TLC model checker when specs/tla/Scheduler.tla exists (requires Java 17+)
tla:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! -f specs/tla/Scheduler.tla ]]; then
      echo "SKIPPED: specs/tla/Scheduler.tla not yet scaffolded (pending Track A — report skipped, not passed)."
      exit 0
    fi
    command -v java >/dev/null 2>&1 || { echo "ERROR: java (17+) is required to run TLC."; exit 1; }
    TLA_JAR="${TLA2TOOLS_JAR:-.artifacts/tla2tools.jar}"
    if [[ ! -f "$TLA_JAR" ]]; then
      mkdir -p "$(dirname "$TLA_JAR")"
      curl -fsSL "https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar" -o "$TLA_JAR"
    fi
    echo "660e7b331afbf57249801377f8352d12d953c838bf94e1dedd6b4c42bc6766c8  $TLA_JAR" | shasum -a 256 -c -
    java -XX:+UseParallelGC -cp "$TLA_JAR" tlc2.TLC \
      -workers auto \
      -metadir .artifacts/tla-states \
      -config specs/tla/Scheduler.cfg \
      specs/tla/Scheduler.tla

# Full local verification suite
verify: check test-models verify-eink tla
