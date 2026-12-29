# Scoped Webhooks & Built-in MCP Flows

Canonical flows for outbound data pushes (`SPEC.md §7`) and AI agent screen management (`SPEC.md §8`).

```mermaid
sequenceDiagram
    autonumber
    participant Hook as Webhook Sender
    participant Agent as MCP Client
    participant Srv as vellum-server
    participant Store as vellum-store (SQLite)
    participant Ren as vellum-render

    Hook->>Srv: POST /api/sources/:name with source token and JSON
    Srv->>Store: Check scope and name, then replace sample and timestamp atomically
    alt Invalid or mismatched token
        Srv-->>Hook: 401 Unauthorized
    else Accepted
        Srv-->>Hook: 204 No Content
        Note over Srv,Store: Resolve on next render without a screen revision
    end

    rect rgb(245, 245, 245)
        Note over Hook,Ren: Scoped Webhook Push (POST /api/webhooks/:slug)
        Hook->>Srv: POST /api/webhooks/:slug (Bearer token, JSON <= 128 KiB)
        Srv->>Store: Constant-time verify SHA-256(token) with scope='webhook' & screen_slug=:slug [INV-SEC-01]
        alt Unauthorized or wrong slug
            Srv-->>Hook: 401/403
        else Authorized
            Srv->>Store: Update screens.data_json & content_hash in place (no revision row) [INV-REV-01]
            opt auto_alert enabled
                Srv->>Store: Upsert or clear ONLY key="webhook:<slug>" alert pin [INV-WH-01]
            end
            Srv->>Ren: Synchronously render default preview PNG (bundled fonts, sanitized SVG) [INV-SEC-02]
            Ren-->>Srv: PNG bytes + SHA-256 + render_ms
            Srv->>Store: Update rendered_hash, screen_renders cache & vellum_webhook_requests_total
            Srv-->>Hook: 200 OK { slug, rendered_hash, render_ms }
        end
    end

    rect rgb(240, 248, 255)
        Note over Agent,Ren: Built-in MCP Streamable HTTP (POST /mcp) with OAuth 2.1 or Static Bearer
        Agent->>Srv: POST /mcp JSON-RPC (Bearer OAuth 2.1 scoped token or static scope='mcp' token)
        Srv->>Store: Constant-time verify SHA-256(token) and check required mcp:* scope (INV-SEC-01)
        alt Unauthorized
            Srv-->>Agent: 401 Unauthorized (WWW-Authenticate resource_metadata RFC 9728)
        else Read / Dry-run (e.g. vellum_preview_screen, requires mcp:read)
            Srv->>Ren: Validate & sanitize DSL/SVG -> render PNG in memory
            Ren-->>Srv: Base64 PNG + render_ms (no DB write)
            Srv-->>Agent: JSON-RPC result
        else Write (e.g. vellum_upsert_screen / vellum_rollback_screen, requires mcp:write)
            Srv->>Store: Snapshot new monotonic revision & re-render [INV-REV-01]
            Srv-->>Agent: JSON-RPC result { revision, rendered_hash }
        end
    end
```
