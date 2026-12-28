---
name: vellum-proof-pr
description: >-
  Assembles an approve-from-proof pull request for Vellum using the path-based
  trigger matrix, invariant IDs, living Mermaid diagrams, and native gh --attach
  visual proof. Use when preparing, reviewing, or finishing any PR in Vellum.
  Don't use for exploratory research or edits outside the Vellum repository.
---

# Vellum Approve-from-Proof PR Contract

Every Vellum PR proves its behavioral claims with fast, executable evidence proportional to what changed. Follow `docs/verification.md` as the single source of truth.

## Workflow

1. **Check the diff against the trigger matrix** (`docs/verification.md` §1):
   - Always run `just check` (`fmt`, `clippy -D warnings`, `cargo test --workspace`) for any Rust change.
   - Touching `vellum-core` or `vellum-store` state/persistence? Invoke `vellum-state-verify`.
   - Touching `vellum-render` (DSL, SVG sanitizer, fonts, dithering, presets)? Invoke `vellum-eink-verify`.
   - Touching `vellum-server` handlers (TRMNL API, webhooks, OIDC, MCP)? Verify integration tests cover happy path, `401`/`403` rejection, path-traversal rejection, and `INV-FW-01` (`update_firmware == false`, `reset_firmware == false`). Update `docs/flows/*.md` only if wire or auth flows changed.
   - Touching `web/` (Phase 3+)? Run the isolated UI walkthrough recorder and attach annotated screenshots.
   - Pure docs/chore/refactor? Run `just check` if code changed and mark inapplicable PR sections `N/A — <reason>`.

2. **Avoid proof theater:**
   - Do **not** paste hand-waved Mermaid diagrams for refactors that did not change states or message flows.
   - When behavior *did* change, update the canonical diagram in `docs/state/*.md` or `docs/flows/*.md` and include the relevant excerpt in the PR body.
   - Every row in the PR **Verification** table must link a concrete claim (with invariant IDs like `INV-FW-01`, `INV-SCHED-02` where applicable) to an actual command or artifact you ran. No row, no claim.

3. **Attach visual proof natively (never commit PR walkthroughs to `main`):**
   - For changed golden PNGs or Phase 3 UI walkthroughs, generate local Markdown referencing relative PNG/MP4 files in `.artifacts/` (gitignored) and upload inline using `gh >= 2.99`:
     ```bash
     gh pr comment <PR> --edit-last --create-if-none \
       --body-file .artifacts/proof.md \
       --attach .artifacts/step-01.png \
       --attach .artifacts/step-02.png
     ```
   - `gh --attach` rewrites matching local image links in place to permanent GitHub-hosted attachments with zero Git history bloat.

4. **Pre-submit hygiene:**
   - Confirm zero secrets, real IPs, MACs, or personal domains appear anywhere in diffs, fixtures, or screenshots.
   - Keep `.github/PULL_REQUEST_TEMPLATE.md` sections concise and falsifiable.
