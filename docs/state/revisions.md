# Screen & Revision Lifecycle

Canonical state diagram for screen mutations, revisions, rollback, and deletion guards (`SPEC.md §5 & §8`).

```mermaid
stateDiagram-v2
    [*] --> Draft : Upsert (UI / MCP / Seed)

    Draft --> Active : Persist screen + append revision 1 [INV-REV-01]

    state Active {
        [*] --> Current
        Current --> Current : UI/MCP definition or vellum_push_data -> append rev N+1, re-render [INV-REV-01]
        Current --> Current : Scoped webhook data push -> update data_json in place (no revision row) [INV-REV-01]
        Current --> Current : Rollback to rev K -> append rev N+1 copying rev K, re-render [INV-REV-01]
    }

    Active --> DeleteRejected : Delete requested & sole enabled playlist item & force=false [INV-REV-02]
    DeleteRejected --> Active : Return 409 Conflict / MCP error

    Active --> Deleted : Delete requested & (not sole enabled item OR force=true)
    Deleted --> [*]
```

## Tracked Invariants

- `INV-REV-01`: Revision numbers are strictly monotonic per screen (`1, 2, 3, ...`); rollback is non-destructive and appends a new revision.
- `INV-REV-02`: Deleting the sole enabled screen in a device's playlist fails unless `force == true`.
