# Screen & Revision Lifecycle

Canonical state diagram for screen mutations, revisions, rollback, and deletion guards (`SPEC.md §5 & §8`).

```mermaid
stateDiagram-v2
    [*] --> Draft : Upsert (UI, MCP, or Seed)

    Draft --> Active : Persist screen and append revision 1 (INV-REV-01)

    state Active {
        [*] --> Current
        Current --> Current : UI or MCP update appends rev N+1 and re-renders (INV-REV-01)
        Current --> Current : Scoped webhook updates data_json in place, no revision (INV-REV-01)
        Current --> Current : Rollback to rev K appends rev N+1 copying rev K (INV-REV-01)
    }

    Active --> DeleteRejected : Delete sole enabled playlist item with force=false (INV-REV-02)
    DeleteRejected --> Active : Return 409 Conflict or MCP error

    Active --> Deleted : Delete non-sole item or force=true
    Deleted --> [*]
```

## Tracked Invariants

- `INV-REV-01`: Revision numbers are strictly monotonic per screen (`1, 2, 3, ...`); rollback is non-destructive and appends a new revision; high-frequency webhook data pushes update `data_json` in place without appending unbounded revisions.
- `INV-REV-02`: Deleting the sole enabled screen in a device's playlist fails unless `force == true`.
