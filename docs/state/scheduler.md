# Smart Scheduler State Machine

Canonical state diagram for `SPEC.md §6`. Update this diagram only when scheduler states, transitions, or invariants change, and align state labels with `vellum-core` enum variants.

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> EvaluatingWake : GET /api/display (device, now, telemetry)

    state EvaluatingWake {
        [*] --> CheckAlerts
        CheckAlerts --> AlertOverride : Active unexpired alert pin exists [INV-SCHED-01, INV-SCHED-03]
        CheckAlerts --> FilterPlaylist : No active alert pin

        FilterPlaylist --> EligibleWindow : >=1 enabled item matches day & hour window [INV-SCHED-04]
        FilterPlaylist --> FallbackAllEnabled : 0 window matches, >=1 enabled item
        FilterPlaylist --> FallbackEmpty : 0 enabled items [INV-SCHED-04]

        EligibleWindow --> AtomicAdvance : Pick cursor % len; BEGIN IMMEDIATE cursor++ [INV-SCHED-05]
        FallbackAllEnabled --> AtomicAdvance : Pick cursor % len; BEGIN IMMEDIATE cursor++ [INV-SCHED-05]
    }

    AlertOverride --> EnsurePng : refresh_rate = min(default, 300); cursor unchanged [INV-SCHED-02]
    AtomicAdvance --> ComputeRefresh : Quiet-hours check with midnight wrap [INV-SCHED-04]
    FallbackEmpty --> ComputeRefresh : Built-in fallback screen; cursor unchanged
    ComputeRefresh --> EnsurePng : quiet_refresh_secs or default_refresh_secs

    EnsurePng --> Respond : Content-addressed PNG ready; update_firmware=false, reset_firmware=false [INV-FW-01]
    Respond --> Idle : 200 OK DisplayResponse
```

## Tracked Invariants

- `INV-FW-01`: `update_firmware == false` and `reset_firmware == false` in every response.
- `INV-SCHED-01`: Active unexpired alert pins preempt playlists and cap `refresh_rate <= min(default_refresh_secs, 300)`.
- `INV-SCHED-02`: Alert override never mutates `playlist.cursor_index`.
- `INV-SCHED-03`: Alert tie-break order: `severity DESC`, device-specific > global, `created_at DESC`, `id DESC`.
- `INV-SCHED-04`: Midnight-wrapping `[start_hour, end_hour)` windows and empty-playlist fallback are total and deterministic.
- `INV-SCHED-05`: Concurrent wakes serialize cursor advancement inside `BEGIN IMMEDIATE`.
- `INV-SCHED-06`: Under stable non-empty eligibility with no permanent alert, every eligible screen is eventually served.
