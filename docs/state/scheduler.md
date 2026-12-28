# Smart Scheduler State Machine

Canonical state diagram for `SPEC.md §6`. Pure transitions live in `vellum-core`; `vellum-store` wraps read + cursor advancement in a `BEGIN IMMEDIATE` transaction. Update this diagram only when scheduler states, transitions, or invariants change, and align state labels with `vellum-core` enum variants.

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> IngestTelemetry : GET /api/display (device, now, telemetry)
    IngestTelemetry --> EvaluatingWake : Record telemetry & update battery pin if < critical / >= critical+0.15 [INV-SCHED-07]

    state EvaluatingWake {
        [*] --> CheckAlerts
        CheckAlerts --> AlertOverride : Active unexpired alert pin exists [INV-SCHED-01, INV-SCHED-03]
        CheckAlerts --> FilterPlaylist : No active alert pin

        FilterPlaylist --> EligibleWindow : >=1 enabled item matches day & hour window (ordered position ASC, id ASC) [INV-SCHED-04]
        FilterPlaylist --> FallbackAllEnabled : 0 window matches, >=1 enabled item
        FilterPlaylist --> FallbackEmpty : 0 enabled items [INV-SCHED-04]

        EligibleWindow --> AtomicAdvance : Pick cursor % len; BEGIN IMMEDIATE cursor++ [INV-SCHED-05]
        FallbackAllEnabled --> AtomicAdvance : Pick cursor % len; BEGIN IMMEDIATE cursor++ [INV-SCHED-05]
    }

    AlertOverride --> EnsurePng : refresh_rate = min(default, 300); cursor unchanged [INV-SCHED-02]
    AtomicAdvance --> ComputeRefresh : Quiet-hours check in device timezone with midnight wrap [INV-SCHED-04]
    FallbackEmpty --> ComputeRefresh : Ephemeral in-memory fallback screen; cursor unchanged
    ComputeRefresh --> EnsurePng : quiet_refresh_secs or default_refresh_secs

    EnsurePng --> Respond : Cached/rendered PNG for (content_hash, width, height, bit_depth); update_firmware=false, reset_firmware=false [INV-FW-01]
    Respond --> Idle : 200 OK DisplayResponse
```

## Tracked Invariants

- `INV-FW-01`: `update_firmware == false` and `reset_firmware == false` in every response.
- `INV-SCHED-01`: Active unexpired alert pins preempt playlists and cap `refresh_rate <= min(default_refresh_secs, 300)`.
- `INV-SCHED-02`: Alert override never mutates `playlist.cursor_index`.
- `INV-SCHED-03`: Alert tie-break order uses numeric severity rank (`critical = 2 > warn = 1`), then device-specific > global, `created_at DESC`, `id DESC`.
- `INV-SCHED-04`: Midnight-wrapping `[start_hour, end_hour)` windows (in device/default timezone), single-null rejection, deterministic playlist ordering (`position ASC, id ASC`), and ephemeral empty-playlist fallback.
- `INV-SCHED-05`: Concurrent wakes serialize cursor advancement inside `BEGIN IMMEDIATE`.
- `INV-SCHED-06`: Under stable non-empty eligibility with no permanent alert, every eligible screen is eventually served.
- `INV-SCHED-07`: Critical battery (`< VELLUM_CRITICAL_BATTERY_VOLTS`) upserts `key = "battery:<device_id>"` (`warn`) before scheduling and clears at `>= VELLUM_CRITICAL_BATTERY_VOLTS + 0.15`.
