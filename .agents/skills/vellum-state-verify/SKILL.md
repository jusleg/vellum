---
name: vellum-state-verify
description: >-
  Verifies Vellum state machines, SQLite persistence invariants, concurrency
  interleavings, and formal models using pure vellum-core transition functions,
  proptest, stateright, and bounded TLA+ trace replay. Use when changing the
  Smart Scheduler, alert pins, quiet hours, screen revisions, OIDC session
  lifecycle, or SQLite migrations. Don't use for renderer-only or static doc
  changes.
---

# Vellum State & Formal Verification

Keep Vellum's state machines bulletproof without spec-to-code drift by testing real Rust transitions exhaustively and anchoring formal specs to executable test vectors.

## Design Rules

1. **Keep decision logic pure in `vellum-core`:**
   - Pass explicit wall-clock time (`now: DateTime<T>` where `T: chrono::TimeZone`) and immutable state snapshots into transition functions (no `Utc::now()`, no hidden globals, no I/O).
   - Keep SQLite `BEGIN IMMEDIATE` transaction wrapping and timezone resolution (`device.timezone` → `VELLUM_TIMEZONE` → `UTC`) in `vellum-store` (`INV-SCHED-05`).
   - Enforce all edge cases from `SPEC.md §6` and `docs/verification.md §2`: numeric severity rank (`critical = 2 > warn = 1`), critical-battery hysteresis (`INV-SCHED-07`), midnight-wrapping windows, single-null rejection, deterministic `position ASC, id ASC` ordering, ephemeral empty-playlist fallback, and unconditional `INV-FW-01`.

2. **Layer 1 — Fast Rust Model Verification (required whenever state/store code changes once Track A lands):**
   - **Naming convention:** Include `model` in every `proptest` / `stateright` test module or function name (e.g. `mod scheduler_model_tests`) so `just test-models` (`cargo test --workspace model`) runs it.
   - **`proptest` command sequences:** Drive random sequences of wakes, alert pin/clear/expiry, playlist edits, webhook pushes, and rollbacks against real `vellum-store` `:memory:` SQLite migrations.
   - **Targeted `stateright` BFS:** Exhaustively explore small bounded state spaces directly over `vellum-core` enums (scheduler preemption/races, OIDC single-use `oidc_pending_auth`, revisions).
   - Run `just test-models`. If `just test-models` reports 0 matching tests (before Track A adds them), record `skipped — pending Track A` instead of claiming passed.

3. **Layer 2 — Bounded TLA+ (`specs/tla/Scheduler.tla`, planned Track A):**
   - Keep TLA+ strictly scoped to `Scheduler.tla` (temporal liveness `INV-SCHED-06` and concurrency interleavings). Local runs require Java 17+ (`java` on `PATH`).
   - Use exact invariant IDs (`INV-FW-01`, `INV-SCHED-01..07`).
   - Run `just tla` whenever `specs/tla/**` or scheduler logic changes (`< 15 s`). If `specs/tla/Scheduler.tla` does not exist yet, report `skipped — not yet scaffolded`.
   - **Anti-drift binding:** Export representative TLC traces (and discovered counterexamples) into `specs/tla/traces/*.json` and replay them as permanent Rust unit tests against `vellum-core`.

4. **Living Diagrams:**
   - Align Mermaid state names in `docs/state/*.md` 1:1 with Rust `enum` variants. Update diagrams **only** when states, transitions, or invariants change.
