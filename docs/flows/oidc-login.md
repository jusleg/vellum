# Generic OIDC Admin Login Sequence (PKCE S256)

Canonical flow for Admin UI sign-in (`SPEC.md §9`).

```mermaid
sequenceDiagram
    autonumber
    participant Br as Browser
    participant Srv as vellum-server
    participant Store as vellum-store (SQLite)
    participant IdP as OIDC Provider

    Br->>Srv: GET /auth/login
    Srv->>Srv: Generate CSPRNG state, nonce, PKCE verifier & S256 challenge [INV-SEC-03]
    Srv->>Store: Persist short-lived pending auth state (single-use)
    Srv-->>Br: Set HttpOnly SameSite=Lax state binding cookie and redirect to IdP authorization_endpoint (code_challenge_method=S256)

    Br->>IdP: Authenticate user (Passkey / MFA)
    IdP-->>Br: 302 Redirect to /auth/callback?code=...&state=...

    Br->>Srv: GET /auth/callback?code=...&state=...
    Srv->>Srv: Verify callback state against browser cookie
    Srv->>Store: Consume & delete pending state (reject replay/mismatch) [INV-SEC-03]
    Srv->>IdP: POST token_endpoint (code + code_verifier + client_secret)
    IdP-->>Srv: id_token (+ access_token)
    Srv->>Srv: Verify signature, iss, aud, azp, sub, exp, nonce & OIDC_ALLOWED_GROUPS [INV-SEC-03]
    alt Validation or group check fails
        Srv-->>Br: 403 Forbidden (no session issued)
    else Allowed
        Srv->>Store: Insert oidc_sessions row (hashed session token, expires_at)
        Srv-->>Br: 302 / with HttpOnly, Secure, SameSite=Lax cookie
    end
```
