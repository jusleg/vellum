---
name: vellum-ui-walkthrough
description: >-
  Records deterministic, pre-click click-annotated Playwright walkthroughs and
  end-to-end local Pocket ID OIDC MP4 videos for Vellum Admin UI changes, then
  attaches them inline to PRs via gh pr comment --attach. Use when modifying
  crates/vellum-server/templates/, web/, src/ui.rs, or src/oidc.rs. Don't use
  for renderer-only, core-only, or doc-only changes.
---

# Vellum UI & Pocket ID OIDC Walkthrough Recorder

Prove every Admin UI and OIDC change visually with pre-click `#1/#2/#3` click indicators, post-click assertions, and inline PR media — without adding Node.js or Chromium to Vellum's production build or runtime.

## Isolation Boundary

- Playwright lives strictly in `tools/walkthrough/` (excluded from production Docker builds via `.dockerignore`, never imported by `Cargo.toml`, `templates/`, or `web/`).
- Never commit walkthrough PNGs or MP4 videos to `main`; output strictly into `.artifacts/walkthrough/` (gitignored).

## Running Walkthroughs

1. **Operational UI walkthrough (dev mode):**
   - Start `vellum-server` against a temporary SQLite DB with `VELLUM_AUTH_MODE=none` and synthetic data only.
   - Run `tools/walkthrough/walkthrough.mjs` with `WALKTHROUGH_MODE=ui` and `VELLUM_URL=http://127.0.0.1:2300`.
2. **End-to-end Pocket ID OIDC video walkthrough (required on OIDC changes):**
   - Start a local `ghcr.io/pocket-id/pocket-id` container in Docker, create an OIDC client (`PKCE S256`) pointing to `http://127.0.0.1:2300/auth/callback`, and run `vellum-server` with `VELLUM_AUTH_MODE=oidc`.
   - Run `tools/walkthrough/walkthrough.mjs` with `WALKTHROUGH_MODE=pocket-id`, `POCKET_ID_URL`, and `POCKET_ID_SETUP_URL` — Chromium CDP's virtual WebAuthn passkey authenticator completes a real passkey sign-in and records `.artifacts/walkthrough/walkthrough.mp4` + annotated step PNGs.

## Publishing Inline to a PR (`gh >= 2.99`)

Post a **new** PR comment (never `--edit-last`) so `gh --attach` uploads images and MP4 video natively and rewrites matching Markdown links in place:

```bash
gh pr comment <PR> \
  --body-file .artifacts/walkthrough/walkthrough.md \
  --attach .artifacts/walkthrough/walkthrough.mp4 \
  --attach .artifacts/walkthrough/step-01.png \
  --attach .artifacts/walkthrough/step-02.png
```
