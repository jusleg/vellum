---
name: vellum-eink-verify
description: >-
  Verifies Vellum's pure-Rust e-ink renderer across multiple device resolutions
  and bit depths using deterministic bundled fonts, pixel-exact golden PNG
  comparisons, SVG sanitizer adversarial tests, and release-mode render latency
  checks. Use when modifying vellum-render, DSL layout, presets, fonts, SVG
  sanitization, or dithering. Don't use for non-rendering backend or doc edits.
---

# Vellum E-Ink Visual & Golden Verification

Verify every visual or rendering change against deterministic multi-resolution golden PNGs so regressions are caught pixel-by-pixel before reaching physical e-ink hardware.

## Hard Renderer Invariants

1. **Bundled fonts only (production AND tests):**
   - Always construct `resvg::usvg::fontdb::Database::new()` and load **only** the `include_bytes!` fonts bundled in `vellum-render`.
   - **Never** call `load_system_fonts()`. Map `sans-serif` and `monospace` explicitly to bundled faces so macOS, Ubuntu, Docker `scratch`/`distroless`, and CI produce bit-for-bit identical pixels.
2. **Device-driven dimensions across all 3 render modes (`dsl`, `svg`, `image`):**
   - Never hardcode `800×480` inside layout, SVG rasterization, or image scaling; compute proportional coordinates and scale cleanly to the requested `(width, height, bit_depth)`.
   - Maintain golden fixtures in `crates/vellum-render/tests/golden/` (planned Track B) covering TRMNL OG (`800×480`, 1-bit), TRMNL X (`1872×1404`, 2-bit), and portrait (`480×800`, 1-bit).
3. **SVG sanitizer corpus (`INV-SEC-02`):**
   - Keep adversarial tests green (`<script>`, `<foreignObject>`, `onload`/`on*`, `javascript:`, external `http(s):`/`file:` URLs, entity expansion).

## Verification Workflow

1. Run `just verify-eink` (`cargo test -p vellum-render`) to assert exact PNG dimensions, grayscale color type, bit depth (`1` or `2`), pixel equality, and SVG sanitization.
   - On mismatch, inspect `target/eink-diff/<fixture>_expected.png`, `target/eink-diff/<fixture>_actual.png`, and `target/eink-diff/<fixture>_diff.png`.
   - Before Track B adds golden tests, record `skipped — pending Track B` rather than claiming golden proof.
2. **Strict golden-blessing rule:**
   - **Never** run `UPDATE_GOLDENS=1` (or `just golden-accept`) blindly to silence a failing test.
   - Update goldens only for intentional visual changes or new presets/resolutions, after visually inspecting both actual and diff PNGs.
   - Committed golden PNGs display natively in GitHub's image diff view; optionally attach diff PNGs in a PR comment via `gh pr comment --attach`.
   - Land font or `resvg` dependency bumps in their own dedicated PR.
3. **Release-mode latency check (local):**
   - **Naming convention:** Tag render latency tests `#[ignore]` with `bench` in the test name so `just bench-render` discovers them.
   - Target `< 25 ms` per screen locally in `--release`; never assert ms thresholds in debug `cargo test`.
