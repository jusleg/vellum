## Summary & Blast Radius
<!-- What changed, why, and which crates / endpoints / devices are affected? -->

## Behavior / Diagrams
<!-- Include updated Mermaid stateDiagram-v2 or sequenceDiagram excerpt ONLY if states, transitions, or wire/auth flows changed (keep docs/state/ & docs/flows/ in sync). Otherwise: N/A — <reason>. -->

## Verification
<!-- Every claim must map to a command or artifact you ran. Reference invariant IDs (INV-*) from docs/verification.md where applicable. -->

| Claim / Invariant | Method | Command or Artifact | Result |
| --- | --- | --- | --- |
| Workspace format, lint, unit tests | `just check` | `cargo fmt --check && cargo clippy -- -D warnings && cargo test --workspace` | |

## Visual Proof
<!-- Changed golden PNGs, render diffs, or Phase 3 annotated UI walkthrough (upload inline via `gh pr comment --attach`). Otherwise: N/A — <reason>. -->

## Risks & Rollback
<!-- Edge cases, migration impact, or how to revert safely. Confirm zero secrets/personal data in diffs or screenshots. -->
