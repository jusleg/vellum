## Summary & Blast Radius
<!-- What changed, why, and which crates / endpoints / devices are affected? -->

## Behavior / Diagrams
<!-- Include updated Mermaid stateDiagram-v2 or sequenceDiagram excerpt ONLY if states, transitions, or wire/auth flows changed (keep docs/state/ & docs/flows/ in sync). Otherwise: N/A — <reason>. -->

## Verification
<!-- Every claim must map to an exact command or artifact you ran. Reference invariant IDs (INV-*) from docs/verification.md where applicable. For unimplemented Phase N checks, write "skipped — not yet scaffolded (Phase N)". -->

| Claim / Invariant | Method | Command or Artifact | Result |
| --- | --- | --- | --- |
| Workspace format, lint, unit tests | `just check` | `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` | |

## Visual Proof
<!-- Committed golden PNGs (reviewed in GitHub image diff) or Phase 3 UI/OIDC walkthrough attached via `gh pr comment --attach` (never commit walkthroughs to main). Otherwise: N/A — <reason>. -->

## Risks & Rollback
<!-- Edge cases, migration impact, or how to revert safely. Confirm zero secrets/personal data in diffs or screenshots. -->
