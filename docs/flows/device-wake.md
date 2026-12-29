# Device Wake & Image Fetch Sequence

Canonical flow for TRMNL hardware polling (`SPEC.md §3 & §6`).

```mermaid
sequenceDiagram
    autonumber
    participant Dev as TRMNL Device
    participant Srv as vellum-server
    participant Store as vellum-store (SQLite WAL)
    participant Ren as vellum-render

    Dev->>Srv: GET /api/display (Access-Token, optional ID, Battery-Voltage, RSSI, Width, Height)
    Srv->>Store: Constant-time lookup by SHA-256(Access-Token) & verify optional ID matches MAC [INV-SEC-01]
    alt Unknown token or MAC mismatch
        Srv-->>Dev: 401 Unauthorized
    else Authenticated
        Srv->>Store: Record device_telemetry, update Prometheus gauges, & maintain battery pin [INV-SCHED-07]
        Srv->>Store: Run Smart Scheduler inside BEGIN IMMEDIATE transaction [INV-SCHED-01..05]
        Store-->>Srv: Selected screen (or alert/fallback) + adaptive refresh_rate
        opt DSL with named sources
            Srv->>Store: Read referenced samples in one snapshot
            Srv->>Srv: Resolve fields and stale markers before computing the render key
        end
        alt Cached PNG missing for render key, width, height and bit depth
            Srv->>Ren: Render DSL/SVG/Image with bundled fonts only
            Ren-->>Srv: Grayscale 1-bit/2-bit PNG bytes + SHA-256
            Srv->>Store: Persist PNG to cache dir & insert screen_renders cache row
        end
        Srv-->>Dev: 200 OK { image_url (VELLUM_DEVICE_BASE_URL), filename, refresh_rate, update_firmware: false, reset_firmware: false } [INV-FW-01]
        Dev->>Srv: GET /screens/sha256.png
        Srv->>Srv: Validate lowercase hex 16..64 .png filename (INV-SEC-02)
        Srv-->>Dev: 200 OK image/png (Cache-Control: immutable)
    end
```
