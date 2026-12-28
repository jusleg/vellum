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
   - Always construct `fontdb::Database::new()` and load **only** the `include_bytes!` fonts bundled in `vellum-render`.
   - **Never** call `load_system_fonts()`. Map `sans-serif` and `monospace` explicitly to bundled faces so macOS, Ubuntu, Docker `scratch`/`distroless`, and CI produce bit-for-bit identical pixels.
2. **Device-driven dimensions:**
   - Do not hardcode `800×480` inside layout math; compute proportional coordinates from the requested `(width, height)`.
   - Maintain golden fixtures in `crates/vellum-render/tests/golden/` covering:
     - Default TRMNL OG (`800×480`, 1-bit grayscale)
     - High-res panel (e.g., `1680×1264` or `1872×1404`, 2-bit grayscale)
     - Portrait orientation (`480×800`, 1-bit grayscale)
3. **SVG sanitizer corpus (`INV-SEC-02`):**
   - Every sanitizer change must keep adversarial tests green (`<script>`, `<foreignObject>`, `onload`/`on*`, `javascript:`, external `http(s):`/`file:` URLs, entity expansion).

## Verification Workflow

1. Run `just verify-eink` to assert:
   - Exact PNG dimensions, grayscale color type, and bit depth (`1` or `2`).
   - Exact pixel equality against committed golden PNGs (`crates/vellum-render/tests/golden/*.png`).
   - On mismatch, inspect `target/eink-diff/<fixture>_{expected,actual,diff}.png`.
2. **Strict golden-blessing rule:**
   - **Never** run `UPDATE_GOLDENS=1` (or `just golden-accept`) blindly to make a failing test pass.
   - Only update goldens when the task **intentionally** changes visual output or adds a preset/resolution.
   - Visually inspect both the rendered PNG and the diff image, then summarize the intentional visual delta in the PR and attach before/after PNGs via `gh pr comment --attach` (or let GitHub's image diff view show committed golden PNG changes).
   - Land font or `resvg` dependency bumps in their own dedicated PR so layout changes are never hidden inside upgrade diffs.
3. **Release-mode latency check:**
   - Run `just bench-render` (always `--release`; never assert ms limits in debug `cargo test`).
   - Target `< 25 ms` per screen locally; treat CI runner timings as advisory.
