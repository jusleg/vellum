---
name: vellum-proof-pr
description: >-
  Assembles an approve-from-proof pull request for Vellum using the path-based
  trigger matrix, invariant IDs, living Mermaid diagrams, and native gh --attach
  visual proof. Use when preparing, reviewing, or finishing any PR in Vellum.
  Don't use for exploratory research or edits outside the Vellum repository.
---

# Vellum Approve-from-Proof PR Contract

Every Vellum PR proves its behavioral claims with fast, executable evidence proportional to what changed. Follow `docs/verification.md` as the single authoritative contract.

## Workflow

1. **Check the diff against the trigger matrix (`docs/verification.md` §1):**
   - Any Rust code change: run `just check`. (Docs/chore-only changes do not require `just check`.)
   - `vellum-core` or `vellum-store` state/persistence changes: invoke `vellum-state-verify`.
   - `vellum-render` changes (DSL, SVG sanitizer, fonts, dithering, presets): invoke `vellum-eink-verify`.
   - `vellum-server` handler changes (TRMNL API, webhooks, OIDC, MCP): verify integration tests cover happy path, `401`/`403` auth rejection, path-traversal rejection, and `INV-FW-01` (`update_firmware == false`, `reset_firmware == false`). Update `docs/flows/*.md` only if wire/auth flows changed.
   - `crates/vellum-server/templates/**` or `web/**` changes (planned Phase 3): run the isolated UI walkthrough recorder (plus local Pocket ID `.mp4` video for OIDC changes) and attach via `gh pr comment --attach`.
   - Never report a skipped/unimplemented check as passed — write `skipped — not yet scaffolded (Phase N)` or `N/A — <reason>`.

2. **Avoid proof theater:**
   - Do **not** paste Mermaid diagrams for pure refactors that did not change states or message flows.
   - When behavior *did* change, update the canonical diagram in `docs/state/*.md` or `docs/flows/*.md` and include the relevant excerpt in the PR body.
   - Every row in the PR **Verification** table must link a concrete claim (referencing `INV-*` IDs where applicable) to an exact command or artifact you actually ran. No row, no claim.

3. **Attach visual proof cleanly:**
   - **Committed golden PNGs (`crates/vellum-render/tests/golden/`):** GitHub renders committed PNG changes inline automatically; optionally attach `target/eink-diff/<fixture>_diff.png` via `gh pr comment --attach`.
   - **UI / OIDC walkthroughs (Phase 3+, NEVER commit to `main`):** Write relative links (`![Step 1](./step-01.png)`) in `.artifacts/walkthrough/walkthrough.md` and post a **new** comment (never `--edit-last`):
     ```bash
     gh pr comment <PR> \
       --body-file .artifacts/walkthrough/walkthrough.md \
       --attach .artifacts/walkthrough/step-01.png \
       --attach .artifacts/walkthrough/step-02.png
     ```

4. **Pre-submit hygiene:**
   - Confirm zero secrets, real IPs, MACs, or personal domains appear anywhere in diffs, fixtures, or screenshots.
