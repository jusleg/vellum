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
- **Quality gate before completing any task:**
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - For rendering changes, generate and visually inspect actual `800×480` PNG outputs.
- **Stay lightweight:** Do not add Chromium, headless browsers, Node.js build toolchains, or external DB/cache dependencies. Keep steady-state RSS under `25 MiB`.
