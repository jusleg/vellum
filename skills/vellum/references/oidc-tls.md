# OIDC Authentication & Public vs. Device URLs

Vellum uses **generic OpenID Connect (Authorization Code + PKCE `S256` + `nonce`)** for both the Admin Web UI (`/`) and MCP OAuth 2.1 browser consent (`/oauth/authorize`). It stores no local password table.

## 1. Two Base URLs (Why Both Exist)

| Variable | Who uses it | Recommended value |
|---|---|---|
| `VELLUM_PUBLIC_BASE_URL` | Web browsers, OIDC IdP callbacks, MCP OAuth 2.1 clients | `https://vellum.example.com` (HTTPS via reverse proxy) |
| `VELLUM_DEVICE_BASE_URL` | ESP32 TRMNL displays fetching `image_url` from `/api/display` | `http://<lan-ip>:2300` (fast LAN HTTP without TLS CA issues on ESP32) or same as public URL |

If `VELLUM_DEVICE_BASE_URL` is unset, Vellum falls back to `VELLUM_PUBLIC_BASE_URL`.

> **Important:** Session cookies set the `Secure` flag automatically whenever `VELLUM_PUBLIC_BASE_URL` starts with `https://`. Always terminate TLS at your reverse proxy before exposing Vellum outside `localhost`.

## 2. Creating an OIDC Client in Your Identity Provider

Create a new OIDC application in **Pocket ID**, **Authentik**, **Authelia**, **Keycloak**, or any standard OIDC provider:

- **Grant type:** Authorization Code with PKCE (`S256`)
- **Redirect / Callback URL (exact):**
  ```text
  https://vellum.example.com/auth/callback
  ```
- **Scopes requested by Vellum:** `openid profile email groups`
- **Client authentication:** Confidential (`OIDC_CLIENT_SECRET` set) or public PKCE-only (`OIDC_CLIENT_SECRET` omitted).

Set these environment variables on Vellum:

```env
VELLUM_AUTH_MODE=oidc
VELLUM_PUBLIC_BASE_URL=https://vellum.example.com
OIDC_ISSUER_URL=https://auth.example.com
OIDC_CLIENT_ID=<your-client-id>
OIDC_CLIENT_SECRET=<your-client-secret>   # optional for public PKCE clients
OIDC_ALLOWED_GROUPS=admins                # optional comma-separated allowlist
```

### Provider-Specific Hints

- **Pocket ID:** Create an OIDC client, set Callback URL to `https://vellum.example.com/auth/callback`, assign your admin user to a group (e.g. `admins`), and put that exact group name in `OIDC_ALLOWED_GROUPS`.
- **Authentik / Keycloak / Authelia:** Ensure the `groups` claim is included in the ID token (or UserInfo endpoint) if `OIDC_ALLOWED_GROUPS` is set. If `OIDC_ALLOWED_GROUPS` is empty/unset, any authenticated user from the issuer is allowed.

## 3. Verifying OIDC Login

1. Open `https://vellum.example.com/` in a browser.
2. Confirm you are redirected to `OIDC_ISSUER_URL` (not logged straight in).
3. Authenticate with your passkey / IdP credentials and confirm you land back on `/` showing your username in the top bar.
4. Click **Sign out** (`POST /auth/logout`) and confirm revisiting `/` requires login again.

## 4. Troubleshooting Common OIDC Errors

| Symptom | Cause & Fix |
|---|---|
| `redirect_uri mismatch` at IdP | IdP callback must match `${VELLUM_PUBLIC_BASE_URL}/auth/callback` with no trailing slash mismatch. |
| `403 Forbidden` after IdP login | User is not in `OIDC_ALLOWED_GROUPS` or IdP did not emit a `groups` claim in the ID token / UserInfo. |
| Login loop back to IdP | `VELLUM_PUBLIC_BASE_URL` is `https://` (sets `Secure` cookie) while you opened Vellum over plain `http://`. |
| `OIDC discovery failed` | Vellum container cannot reach `${OIDC_ISSUER_URL}/.well-known/openid-configuration` (check DNS, firewall, or TLS certs). |

## 5. Local Development Bypass (`VELLUM_AUTH_MODE=none`)

For local testing only (e.g. `http://127.0.0.1:2300`), you can set `VELLUM_AUTH_MODE=none`. Vellum displays a prominent warning banner in the UI when auth is bypassed. **Never** run `VELLUM_AUTH_MODE=none` on an untrusted or internet-exposed network.
