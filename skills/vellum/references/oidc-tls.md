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
- **Scopes requested by Vellum:** `openid profile email` (plus `groups` automatically when `OIDC_ALLOWED_GROUPS` is non-empty).
- **Client authentication:** Confidential (`OIDC_CLIENT_SECRET` set, sent via `client_secret_post` form body) or public PKCE-only (`OIDC_CLIENT_SECRET` omitted).

Set these environment variables on Vellum (keep comments on separate lines for systemd `EnvironmentFile=` compatibility):

```env
VELLUM_AUTH_MODE=oidc
VELLUM_PUBLIC_BASE_URL=https://vellum.example.com
OIDC_ISSUER_URL=https://auth.example.com
OIDC_CLIENT_ID=<your-client-id>
# Optional for public PKCE clients (omit if your IdP client has no secret)
OIDC_CLIENT_SECRET=<your-client-secret>
# Optional comma-separated group allowlist (omit to allow any authenticated IdP user)
OIDC_ALLOWED_GROUPS=admins
```

### Provider-Specific Hints

- **Pocket ID:** Create an OIDC client, set Callback URL to `https://vellum.example.com/auth/callback`, assign your admin user to a group (e.g. `admins`), and put that exact group name in `OIDC_ALLOWED_GROUPS`.
- **Authentik / Keycloak / Authelia:** Ensure `client_secret_post` is allowed on the token endpoint (if using a client secret), and ensure the `groups` claim is included in the ID token or UserInfo endpoint when `OIDC_ALLOWED_GROUPS` is set.

## 3. Verifying OIDC Login

1. Open `https://vellum.example.com/` in a browser.
2. Confirm you are redirected to `OIDC_ISSUER_URL` (not logged straight in).
3. Authenticate with your passkey / IdP credentials and confirm you land back on `/` showing your username in the top bar.
4. Click **Sign out** (`POST /auth/logout`). This clears Vellum's session cookie and redirects to `/auth/login`. *(Note: if your IdP still has an active SSO session in your browser, the IdP may sign you right back in until you also sign out of the IdP or test in a private window.)*

## 4. Troubleshooting Common OIDC Errors

| Symptom | Cause & Fix |
|---|---|
| `503 Service Unavailable` at `/auth/login` | `OIDC_ISSUER_URL` or `OIDC_CLIENT_ID` is empty/unset; configure them and restart Vellum. |
| `redirect_uri mismatch` at IdP | IdP callback must match `${VELLUM_PUBLIC_BASE_URL}/auth/callback` with no trailing slash mismatch. |
| `invalid_scope` at IdP | IdP rejected the `groups` scope; either enable `groups` on your IdP client or unset `OIDC_ALLOWED_GROUPS`. |
| `403 Forbidden` on token exchange | IdP rejected `client_secret_post` or secret mismatch; enable `client_secret_post` in the IdP client or double-check `OIDC_CLIENT_SECRET`. |
| `403 Forbidden` after IdP login | User is not in `OIDC_ALLOWED_GROUPS`, or IdP did not emit a `groups` claim in the ID token / UserInfo. |
| Login loop back to IdP | `VELLUM_PUBLIC_BASE_URL` is `https://` (sets `Secure` cookie) while you opened Vellum over plain `http://`. |
| `OIDC discovery failed` | Vellum cannot reach `${OIDC_ISSUER_URL}/.well-known/openid-configuration`, or the discovered `issuer` does not exactly match `OIDC_ISSUER_URL`. |

## 5. Local Development Bypass (`VELLUM_AUTH_MODE=none`)

For local testing only (e.g. `http://127.0.0.1:2300`), you can set `VELLUM_AUTH_MODE=none`. Vellum displays a prominent warning banner in the UI when auth is bypassed. **Never** run `VELLUM_AUTH_MODE=none` on an untrusted or internet-exposed network.

## Next Steps

- Pair your TRMNL display and configure playlists: [trmnl-pairing.md](trmnl-pairing.md)
- Connect AI agents via `/mcp` and wire webhooks: [mcp-and-webhooks.md](mcp-and-webhooks.md)
