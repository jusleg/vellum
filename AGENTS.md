# Working on Vellum

Vellum is an open-source-bound Rust TRMNL BYOS e-ink server. Every commit should be clean enough to publish publicly.

## Hard Rules

- **No secrets or personal infrastructure data in Git:** Never commit `.env` files, API tokens, real IP addresses, MAC addresses, personal domains, or hostnames. Use generic placeholders (`example.com`, `AA:BB:CC:DD:EE:FF`) in docs, examples, and tests.
- **Follow `SPEC.md`:** Keep crate boundaries acyclic (`vellum-core` ← `vellum-render` / `vellum-store` ← `vellum-server`). Update `SPEC.md` if an interface intentionally changes.
- **Device safety invariant:** `/api/display` MUST ALWAYS return `"update_firmware": false` and `"reset_firmware": false`. Never implement OTA firmware pushing.
- **Security invariants:**
  - Constant-time comparison (`subtle::ConstantTimeEq`) for all token/key checks.
  - Store only SHA-256 hashes of tokens in SQLite.
  - Strict allowlist sanitization on all user/AI-supplied raw SVGs (no `<script>`, no `<foreignObject>`, no `on*` event attributes, no external URLs/fetches).
  - Never allow path traversal on `/screens/:filename`.
  - OIDC MUST use PKCE `S256`, validate `state`/`nonce`, and enforce `OIDC_ALLOWED_GROUPS` when configured.
- **Approve from proof:** Follow the path-based trigger matrix in [docs/verification.md](docs/verification.md) and the repo-local contributor skills in `.agents/skills/` (`vellum-proof-pr`, `vellum-state-verify`, `vellum-eink-verify`).
- **Keep agent instructions crystal clear:** Contributor skills live in `.agents/skills/vellum-*`; the standalone user-installable deployment & MCP skill will live in `skills/vellum/` (planned Phase 4 — not yet present). Keep all agent instructions short, unambiguous, and free of contradictions; maintainers may optionally run multi-model clarity reviews on material instruction edits.
- **Pure-Rust operational UI (planned Phase 3):** Implement the Admin UI using compile-time-checked Rust SSR (`askama` in `crates/vellum-server/templates/`) + static CSS/HTMX/JS assets in `web/` embedded via `rust-embed` (zero Node.js build toolchain). Authoring is MCP-first; the UI is for viewing, deleting, settings, alerts, tokens, and rollback.
- **Quality gate before completing a task (per `docs/verification.md` §1):**
  - Any Rust code change: `just check` (or manually: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`). Docs-only changes do not require `just check`.
  - State/scheduler/store changes: also run `just test-models` (and `just tla` when `specs/tla/Scheduler.tla` exists and scheduler logic or TLA+ specs changed).
  - Renderer changes: also run `just verify-eink` and visually inspect rendered PNG outputs (never call `fontdb::Database::load_system_fonts()`; never blindly run `UPDATE_GOLDENS=1`).
- **Stay lightweight:** Do not add Chromium, headless browsers, Node.js build toolchains, or external DB/cache dependencies to the Rust workspace, `web/` runtime assets, or production Docker image. Keep steady-state RSS under `25 MiB`. Isolated dev/CI-only verification scripts under `tools/` (planned Phase 3, excluded from the Docker build context via `.dockerignore` and never imported by the server) are permitted.
