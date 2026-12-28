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
   - Pass explicit wall-clock time (`now: DateTime<Tz>`) and immutable state snapshots into transition functions (no `Utc::now()`, no hidden globals, no I/O).
   - Keep SQLite `BEGIN IMMEDIATE` transaction wrapping in `vellum-store` (`INV-SCHED-05`).
   - Resolve edge cases explicitly (see `SPEC.md §6` and `docs/verification.md §2`): empty playlists, midnight-wrapping `[start_hour, end_hour)` windows, alert tie-breaking, and unconditional `INV-FW-01`.

2. **Layer 1 — Fast Rust Model Verification (required on every PR):**
   - **`proptest` command sequences:** Drive random sequences of device wakes, alert pin/clear/expiry, playlist edits, webhook pushes, and revision rollbacks against **real `vellum-store` `:memory:` SQLite** (with real migrations) and compare observable outputs against a compact reference model.
   - **Targeted `stateright` BFS:** Exhaustively explore small bounded state spaces (e.g., 2 screens, 2 alert pins, concurrent wakes, OIDC single-use state/nonce) directly over real `vellum-core` enums and transitions.
   - Run via `just test-models`.

3. **Layer 2 — Bounded TLA+ (`specs/tla/Scheduler.tla`, event-driven):**
   - Keep TLA+ strictly scoped to `Scheduler.tla` (where temporal liveness `INV-SCHED-06` and concurrency interleavings earn the cost). Do not duplicate routine CRUD into `.tla`.
   - Use the exact invariant IDs from `docs/verification.md §2` (`INV-FW-01`, `INV-SCHED-01..06`).
   - Run `just tla` whenever `specs/tla/**` or scheduler logic changes (target `< 15 s` on bounded constants).
   - **Anti-drift binding:** Export representative TLC traces (and any counterexamples found during development) into `specs/tla/traces/*.json` and replay them as permanent Rust unit tests against `vellum-core`.

4. **Living Diagrams:**
   - Align Mermaid state names in `docs/state/*.md` 1:1 with Rust `enum` variants.
   - Update `docs/state/scheduler.md` or `docs/state/revisions.md` **only** when states, transitions, or invariants change; never regenerate diagrams for pure refactors.
