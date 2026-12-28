# Vellum Verification & "Approve from Proof" Contract

Vellum is engineered for **approve-from-proof** review: every PR backs its behavioral claims with fast, reproducible evidence proportional to what changed, so a reviewer can verify correctness without guessing or running the stack manually.

This document is the shared contract used by humans, CI, and the repo-local skills in `.agents/skills/`.

---

## 1. Path-Based Trigger Matrix

Only attach evidence that applies to the changed paths. Mark untouched PR template sections `N/A — <1-line reason>` to avoid proof theater.

| Changed Paths | Required Proof | Target Warm Budget |
| --- | --- | --- |
| **Any Rust code** (`crates/**`, `Cargo.toml`) | `just check` (`fmt`, `clippy -D warnings`, `cargo test --workspace`) | `< 60 s` |
| **State machines & persistence** (`crates/vellum-core/**`, `crates/vellum-store/**`) | `just test-models` (`proptest` against real `:memory:` SQLite + targeted `stateright` BFS); update `docs/state/*.md` Mermaid diagram **only if states/transitions changed**; run `just tla` if scheduler logic or `specs/tla/**` changed | `< 15 s` Rust / `< 15 s` TLC |
| **Renderer, fonts, DSL, presets** (`crates/vellum-render/**`) | `just verify-eink` (pixel-exact multi-resolution golden PNGs + SVG sanitizer adversarial corpus); visually inspect any intentional diff before running `UPDATE_GOLDENS=1`; `--release` latency check (`just bench-render`, advisory on CI) | `< 15 s` |
| **Protocol, webhooks, OIDC, MCP** (`crates/vellum-server/**`) | Integration tests covering happy path + `401`/`403` auth rejection + path-traversal rejection + unconditional `INV-FW-01` (`update_firmware == false`, `reset_firmware == false`); update `docs/flows/*.md` sequence diagram **only if wire/auth flow changed** | `< 20 s` |
| **Admin UI** (`web/**`, Phase 3+) | Isolated Playwright walkthrough (`tools/walkthrough/`) with pre-click `#1/#2/#3` coordinate annotations & post-click assertions, attached inline via `gh pr comment --body-file ... --attach ...` | `< 60 s` |
| **Docs / chores / pure refactors** | `just check` (if code touched); mark inapplicable proof sections `N/A` | `< 15 s` |

---

## 2. Invariant Registry (Shared Across Spec, Formal Models & Tests)

Reference invariant IDs verbatim in `specs/tla/`, Rust test names/comments, and PR verification tables:

| ID | Scope | Invariant |
| --- | --- | --- |
| `INV-FW-01` | Device API | Every `/api/display` response MUST emit `update_firmware == false` and `reset_firmware == false`. |
| `INV-SEC-01` | Auth | All device, webhook, MCP, and admin token checks use constant-time comparison against SHA-256 hashes; plaintext tokens are never persisted. |
| `INV-SEC-02` | SVG / Paths | Raw SVGs pass strict allowlist sanitization (zero scripts, `foreignObject`, `on*`, or external URLs); `/screens/:filename` rejects path traversal. |
| `INV-SEC-03` | OIDC | Admin OIDC enforces PKCE `S256`, single-use `state`/`nonce`, and `OIDC_ALLOWED_GROUPS` when configured. |
| `INV-SCHED-01` | Scheduler | An active unexpired alert pin always preempts normal playlist items and caps `refresh_rate <= min(default_refresh_secs, 300)`. |
| `INV-SCHED-02` | Scheduler | Alert preemption MUST NOT advance `playlist.cursor_index`. |
| `INV-SCHED-03` | Scheduler | Alert tie-breaking is total and deterministic: `severity DESC`, device-specific before global, `created_at DESC`, `id DESC`. |
| `INV-SCHED-04` | Scheduler | Time windows (`playlist_items` and `quiet_hours`) handle midnight wrap (`start_hour > end_hour`) identically; empty/zero-enabled playlists return a fallback screen without error or cursor corruption. |
| `INV-SCHED-05` | Scheduler | Concurrent `/api/display` wakes advance `cursor_index` atomically (`BEGIN IMMEDIATE`), never double-serving or corrupting the cursor. |
| `INV-SCHED-06` | Scheduler | Under stable non-empty eligibility with no permanent alert, every eligible screen is eventually served (liveness). |
| `INV-REV-01` | Revisions | `screen_revisions.revision` is strictly monotonic per screen; rollback appends a new revision rather than destroying history. |
| `INV-REV-02` | Revisions | Deleting the sole enabled playlist item is rejected unless `force == true`. |
| `INV-WH-01` | Webhooks | Webhook `auto_alert` for `:slug` may only upsert or clear `key = "webhook:<slug>"` and never clears manual or MCP pins. |

---

## 3. Formal Verification Architecture (Zero-Drift Hybrid)

Vellum avoids spec-to-code drift by keeping decision logic pure and verifying in two tightly coupled layers:

1. **Executable Rust Models (every PR — required):**
   - Put I/O-free state transition cores in `vellum-core` with explicit timestamps (`now: DateTime<Tz>`).
   - Run `proptest` command-sequence tests (`256` cases locally/PR) comparing an obvious reference model against real `vellum-store` `:memory:` SQLite migrations and transactions.
   - Run targeted `stateright` exhaustive BFS checks directly over `vellum-core` state enums for small critical state spaces (scheduler preemption/races, OIDC state lifecycle, revisions).
2. **Bounded TLA+ Spec (`specs/tla/Scheduler.tla` — event-driven on scheduler/TLA+ changes):**
   - Introduced alongside Track A/C scheduler implementation (not scaffolded ahead of real code).
   - Verified by TLC in CI **only when `specs/tla/**` or scheduler files change** (no daily cron required; finishes in `< 15 s` on bounded constants).
   - Anchored to Rust via shared invariant IDs (`INV-SCHED-*`) and **TLC trace replay** (`specs/tla/traces/*.json`) replayed inside `cargo test` so spec and code cannot drift.

---

## 4. Multi-Resolution E-Ink Visual Verification

- **Deterministic fonts in production & tests:** `vellum-render` constructs `fontdb::Database::new()` and **never** calls `load_system_fonts()`, mapping `sans-serif` and `monospace` exclusively to bundled `include_bytes!` fonts. Output is bit-for-bit identical across macOS, Ubuntu, Docker `scratch`/`distroless`, and CI.
- **Device-driven dimensions:** Golden fixtures in `crates/vellum-render/tests/golden/` cover the default TRMNL OG canvas (`800×480`, 1-bit) plus multi-resolution/bit-depth targets (e.g., high-res 2-bit and portrait `480×800`).
- **Golden discipline:**
  - Compare decoded pixels exactly **and** assert PNG dimensions, grayscale color type, and bit depth (`1` or `2`).
  - On mismatch, write `expected.png`, `actual.png`, and `diff.png` (changed pixels highlighted) to `target/eink-diff/`.
  - **Never** run `UPDATE_GOLDENS=1` blindly to silence a failure. Visually inspect actual + diff PNGs and attach changed images to the PR.
- **Latency budget:** `< 25 ms` local `--release` render target per screen. Always benchmark with `--release` (never assert ms limits inside debug `cargo test`); CI perf checks remain advisory to avoid shared-runner noise.

---

## 5. Visual PR Proof & UI Walkthroughs (Phase 3+)

- **Zero-Node runtime boundary:** Playwright lives exclusively in an isolated `tools/walkthrough/` directory (excluded via `.dockerignore`, never referenced by `Cargo.toml` or `web/`).
- **Pre-click annotation:** Each walkthrough step captures the **pre-click frame**, draws a numbered click ring (`#1`, `#2`, `#3`) at the actual pointer coordinates plus an action caption, clicks, waits on an explicit post-click assertion, and captures the resulting frame. This preserves click proof even when clicking dismisses a modal or navigates.
- **Inline PR publishing via native `gh --attach` (`gh >= 2.99`):**
  - Generate numbered PNGs (and optional MP4) plus `walkthrough.md` referencing local relative paths (`![Step 1](./step-01.png)`) in a gitignored directory (`.artifacts/walkthrough/`).
  - Publish directly to the PR with zero Git branch bloat and zero 14-day artifact expiry:
    ```bash
    gh pr comment <PR> --edit-last --create-if-none \
      --body-file .artifacts/walkthrough/walkthrough.md \
      --attach .artifacts/walkthrough/step-01.png \
      --attach .artifacts/walkthrough/step-02.png
    ```
  - `gh --attach` uploads attachments natively to GitHub and rewrites the Markdown image references in place.
  - External fork PRs without push access fall back to GitHub Actions artifacts.
  - Never commit walkthrough screenshots to `main`.
