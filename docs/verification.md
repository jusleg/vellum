# Vellum Verification & "Approve from Proof" Contract

Vellum is engineered for **approve-from-proof** review: every PR backs its behavioral claims with fast, reproducible evidence proportional to what changed, so a reviewer can verify correctness without guessing or running the stack manually.

This document is the single authoritative contract used by humans, CI, and the repo-local contributor skills in `.agents/skills/`.

---

## 1. Path-Based Trigger Matrix

Only attach evidence that applies to the changed paths. Mark untouched PR template sections `N/A — <1-line reason>` to avoid proof theater. If a planned check (e.g. `specs/tla/Scheduler.tla` or `tools/walkthrough/`) has not been introduced yet, report `skipped — not yet scaffolded (Phase N)` rather than claiming it passed.

| Changed Paths | Required Local / PR Proof | Target Warm Budget |
| --- | --- | --- |
| **Any Rust code** (`crates/**`, `Cargo.toml`) | `just check` (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`) | `< 60 s` |
| **State machines & persistence** (`crates/vellum-core/**`, `crates/vellum-store/**`) | `just test-models` (`proptest` against real `:memory:` SQLite + targeted `stateright` BFS — requires `>= 1` matching `*model*` test once Track A lands); update `docs/state/*.md` Mermaid diagram **only if states/transitions changed**; run `just tla` once `specs/tla/Scheduler.tla` exists and scheduler logic or `specs/tla/**` changed | `< 15 s` Rust / `< 15 s` TLC |
| **Renderer, fonts, DSL, presets** (`crates/vellum-render/**`) | `just verify-eink` (pixel-exact multi-resolution golden PNGs + SVG sanitizer adversarial corpus); visually inspect any intentional diff before running `UPDATE_GOLDENS=1`; run `just bench-render` locally in `--release` once Track B adds `#[ignore]` `*bench*` tests | `< 15 s` |
| **Protocol, webhooks, OIDC, MCP** (`crates/vellum-server/**`) | Integration tests covering happy path + `401`/`403` auth rejection + path-traversal rejection + unconditional `INV-FW-01` (`update_firmware == false`, `reset_firmware == false`); update `docs/flows/*.md` sequence diagram **only if wire/auth flow changed** | `< 20 s` |
| **Admin UI & OIDC E2E** (`crates/vellum-server/templates/**`, `web/**`, Phase 3+) | Isolated Playwright walkthrough (`tools/walkthrough/`, planned Phase 3) with pre-click `#1/#2/#3` coordinate annotations & post-click assertions; for OIDC changes, end-to-end recorded `.mp4` walkthrough against a real local **Pocket ID** Docker container, attached inline via `gh pr comment --attach` | `< 60 s` |
| **Docs / chores (no Rust code)** | `just check` not required; mark inapplicable PR sections `N/A — docs/chore only` | — |

CI runs `rust-verify` (`fmt`, `clippy -D warnings`, `PROPTEST_CASES=256 cargo test --workspace`) on every pull request and push to `main`. Once `specs/tla/Scheduler.tla` exists, `tla-verify` runs on pushes to `main` and on pull requests that touch `specs/tla/**`, `crates/vellum-core/**`, `crates/vellum-store/**`, or `docs/state/scheduler.md`.

---

## 2. Invariant Registry (Shared Across Spec, Formal Models & Tests)

Reference invariant IDs verbatim in `specs/tla/`, Rust test names/comments, and PR verification tables:

| ID | Scope | Invariant |
| --- | --- | --- |
| `INV-FW-01` | Device API | Every `/api/display` response MUST emit `update_firmware == false` and `reset_firmware == false`. |
| `INV-SEC-01` | Auth | All device, webhook, MCP, and admin token checks use constant-time comparison against SHA-256 hashes; plaintext tokens are never persisted. |
| `INV-SEC-02` | SVG / Paths | Raw SVGs pass strict allowlist sanitization (zero scripts, `foreignObject`, `on*`, or external URLs); `/screens/:filename` rejects path traversal. |
| `INV-SEC-03` | OIDC | Admin OIDC enforces PKCE `S256`, single-use `state`/`nonce` stored in `oidc_pending_auth`, hashed session tokens in `oidc_sessions`, and `OIDC_ALLOWED_GROUPS` when configured. |
| `INV-SCHED-01` | Scheduler | An active unexpired alert pin always preempts normal playlist items and caps `refresh_rate <= min(default_refresh_secs, 300)`. |
| `INV-SCHED-02` | Scheduler | Alert preemption MUST NOT advance `playlist.cursor_index`. |
| `INV-SCHED-03` | Scheduler | Alert tie-breaking is total and deterministic using numeric severity rank (`critical = 2 > warn = 1`, never textual `severity DESC`), then device-specific before global, `created_at DESC`, `id DESC`. |
| `INV-SCHED-04` | Scheduler | Time windows (`playlist_items` and `quiet_hours`) handle midnight wrap (`start_hour > end_hour`) identically in the resolved device timezone, reject single-null windows, order playlist items deterministically (`position ASC, id ASC`), and return an ephemeral in-memory fallback screen when zero items are enabled without corrupting `cursor_index`. |
| `INV-SCHED-05` | Scheduler | Concurrent `/api/display` wakes advance `cursor_index` atomically (`BEGIN IMMEDIATE`), never double-serving or corrupting the cursor. |
| `INV-SCHED-06` | Scheduler | Under stable non-empty eligibility with no permanent alert, every eligible screen is eventually served (liveness). |
| `INV-SCHED-07` | Battery | Critical battery (`< VELLUM_CRITICAL_BATTERY_VOLTS`) upserts `key = "battery:<device_id>"` (`warn`) before scheduling and clears it only at `>= VELLUM_CRITICAL_BATTERY_VOLTS + 0.15` hysteresis. |
| `INV-REV-01` | Revisions | `screen_revisions.revision` is strictly monotonic per screen; rollback appends a new revision rather than destroying history; high-frequency webhook data pushes update `data_json` in place without appending unbounded revisions. |
| `INV-REV-02` | Revisions | Deleting the sole enabled playlist item is rejected unless `force == true`. |
| `INV-WH-01` | Webhooks | Webhook `auto_alert` for `:slug` may only upsert or clear `key = "webhook:<slug>"` and never clears manual, battery, or MCP pins. |

---

## 3. Formal Verification Architecture (Zero-Drift Hybrid)

1. **Executable Rust Models (required once Track A lands):**
   - Pure I/O-free state transition cores live in `vellum-core` (taking explicit `now: DateTime<T>` where `T: chrono::TimeZone`). `vellum-store` owns SQLite migrations and `BEGIN IMMEDIATE` transactional orchestration.
   - **Naming convention:** Name all `proptest` and `stateright` model test modules/functions with `model` in the path (e.g., `mod scheduler_model_tests`) so `just test-models` (`cargo test --workspace model`) discovers them. `just test-models` checks the matched test count so 0-test runs cannot masquerade as passes.
2. **Bounded TLA+ Spec (`specs/tla/Scheduler.tla` — planned Track A, event-driven):**
   - Local prerequisite: Java 17+ (`java` on `PATH`); CI pins Temurin Java 21 via `actions/setup-java`.
   - Verified by TLC in CI **only when `specs/tla/Scheduler.tla` exists and `specs/tla/**` or scheduler files change** (`< 15 s` on bounded constants; no daily cron required).
   - Anchored to Rust via shared invariant IDs (`INV-SCHED-*`) and **TLC trace replay** (`specs/tla/traces/*.json`) executed inside `cargo test` so spec and code cannot drift.

---

## 4. Multi-Resolution E-Ink Visual Verification

- **Deterministic fonts in production & tests:** `vellum-render` constructs `resvg::usvg::fontdb::Database::new()` and **never** calls `load_system_fonts()`, mapping `sans-serif` and `monospace` exclusively to bundled `include_bytes!` fonts.
- **Device-driven dimensions:** Golden fixtures in `crates/vellum-render/tests/golden/` (planned Track B) cover TRMNL OG (`800×480`, 1-bit), TRMNL X (`1872×1404`, 2-bit), and portrait (`480×800`, 1-bit) canvases across all three render modes (`dsl`, `svg`, `image`).
- **Golden discipline:**
  - Assert exact PNG dimensions, grayscale color type, bit depth (`1` or `2`), and pixel-exact equality.
  - On mismatch, write `target/eink-diff/<fixture>_expected.png`, `target/eink-diff/<fixture>_actual.png`, and `target/eink-diff/<fixture>_diff.png`.
  - **Never** run `UPDATE_GOLDENS=1` blindly. Visually inspect actual + diff PNGs; committed golden PNGs review natively in GitHub's image diff view (and optionally attach extra diff PNGs via `gh pr comment --attach`).
- **Latency budget (`--release` local benchmark):**
  - **Naming convention:** Tag render latency benchmark tests `#[ignore]` and include `bench` in the test name so `just bench-render` discovers them cleanly.
  - Target `< 25 ms` per screen locally in `--release`. Never assert ms limits in debug `cargo test`.

---

## 5. Visual PR Proof & UI / OIDC Walkthroughs (Planned Phase 3)

- **Zero-Node runtime boundary:** Playwright lives exclusively in isolated `tools/walkthrough/` (planned Phase 3, excluded from the Docker build context via `.dockerignore`, never imported by `Cargo.toml`, `templates/`, or `web/`).
- **Pre-click annotation:** Capture the **pre-click frame**, draw a numbered click ring (`#1`, `#2`, `#3`) at the actual pointer coordinates plus an action caption, click, wait on an explicit post-click assertion, and capture the resulting frame.
- **End-to-end OIDC video verification:** When implementing or changing OIDC (`SPEC.md §9`), spin up a real local **Pocket ID** container in Docker, configure a real OIDC client (`PKCE S256` + `OIDC_ALLOWED_GROUPS`), and record the full browser login → redirect → callback → session → Admin UI walkthrough as `.mp4`.
- **Inline PR publishing via native `gh --attach` (`gh >= 2.99`):**
  - Generate PNGs / `.mp4` and `.artifacts/walkthrough/walkthrough.md` referencing relative paths (`![Step 1](./step-01.png)`).
  - Post a **new** PR comment (never `--edit-last`, which can overwrite an unrelated comment):
    ```bash
    gh pr comment <PR> \
      --body-file .artifacts/walkthrough/walkthrough.md \
      --attach .artifacts/walkthrough/step-01.png \
      --attach .artifacts/walkthrough/step-02.png
    ```
  - `gh --attach` uploads PNG/MP4 files directly to native GitHub attachment storage and rewrites matching Markdown links in place with zero Git history bloat and no 14-day artifact expiry. External fork PRs without push access fall back to GitHub Actions artifacts (planned Phase 3).
  - Never commit walkthrough screenshots or videos to `main`.

## Publishing the install guide and managing public CI

Build the static guide with `sh site/build.sh`. Open `.artifacts/site/index.html` locally. Only that output directory is published. The Vercel button builds the same guide. The Rust server requires persistent storage.

After the repository becomes public, select **Require approval for all external contributors** in [Actions settings](https://github.com/jusleg/vellum/settings/actions). Review the diff, including build scripts and workflow changes, before approving each fork run. Keep PRs on standard GitHub-hosted runners with read-only permissions and no deployment secrets. Superseded runs cancel automatically. Release writes are restricted to the jobs that publish images and binaries.

The guide is public even when this repository is private. To publish the guide, choose **GitHub Actions** in Pages settings, set the repository variable `PUBLISH_PAGES=true`, and run **Install guide** from main. Verify the gallery, prompt copy button and pairing links. Further guide changes publish on main. To stop updates, remove the variable. To remove an already published site, unpublish it in Pages settings.
