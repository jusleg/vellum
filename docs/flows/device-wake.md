# Device Wake & Image Fetch Sequence

Canonical flow for TRMNL hardware polling (`SPEC.md §3 & §6`).

```mermaid
sequenceDiagram
    autonumber
    participant Dev as TRMNL Device
    participant Srv as vellum-server
    participant Store as vellum-store (SQLite WAL)
    participant Ren as vellum-render

    Dev->>Srv: GET /api/display (ID, Access-Token, Battery-Voltage, RSSI, Width, Height)
    Srv->>Store: Lookup device by MAC & verify SHA-256(Access-Token) in constant time [INV-SEC-01]
    alt Unknown device or bad token
        Srv-->>Dev: 401 Unauthorized
    else Authenticated
        Srv->>Store: Record device_telemetry sample & update Prometheus gauges
        Srv->>Store: Run Smart Scheduler inside BEGIN IMMEDIATE transaction [INV-SCHED-01..05]
        Store-->>Srv: Selected screen (or alert/fallback) + adaptive refresh_rate
        alt Cached PNG missing for (screen_hash, width, height, bit_depth)
            Srv->>Ren: Render DSL/SVG/Image with bundled fonts only
            Ren-->>Srv: Grayscale 1-bit/2-bit PNG bytes + SHA-256
            Srv->>Srv: Persist content-addressed PNG to cache dir
        end
        Srv-->>Dev: 200 OK { image_url, filename, refresh_rate, update_firmware: false, reset_firmware: false } [INV-FW-01]
        Dev->>Srv: GET /screens/<sha256>.png
        Srv->>Srv: Validate ^[a-f0-9]{16,64}\.png$ [INV-SEC-02]
        Srv-->>Dev: 200 OK image/png (Cache-Control: immutable)
    end
```
