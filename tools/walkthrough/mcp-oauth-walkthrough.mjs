import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { chromium } from 'playwright';

const VELLUM_URL = (process.env.VELLUM_URL || 'http://localhost:2300').replace(/\/$/, '');
const POCKET_ID_URL = (process.env.POCKET_ID_URL || 'http://localhost:1411').replace(/\/$/, '');
const POCKET_ID_SETUP_URL = process.env.POCKET_ID_SETUP_URL || '';
const OUT_DIR = path.resolve(process.env.OUT_DIR || '.artifacts/walkthrough-oauth');
const CALLBACK_PORT = 43210;
const CALLBACK_URI = `http://127.0.0.1:${CALLBACK_PORT}/callback`;

fs.mkdirSync(OUT_DIR, { recursive: true });
const steps = [];

function base64url(buf) {
  return buf.toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

async function annotateAndClick(page, locator, label, expected) {
  await locator.waitFor({ state: 'visible', timeout: 15000 });
  await locator.scrollIntoViewIfNeeded();
  const box = await locator.boundingBox();
  if (!box) throw new Error(`Could not resolve bounding box for: ${label}`);

  const stepNum = steps.length + 1;
  const cx = box.x + box.width / 2;
  const cy = box.y + box.height / 2;

  await page.evaluate(({ cx, cy, stepNum, label }) => {
    document.getElementById('__vellum_walkthrough_overlay')?.remove();
    const root = document.createElement('div');
    root.id = '__vellum_walkthrough_overlay';
    root.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647;';

    const ring = document.createElement('div');
    ring.style.cssText = `position:fixed;left:${cx - 22}px;top:${cy - 22}px;width:44px;height:44px;border-radius:50%;border:4px solid #e11d48;background:rgba(225,29,72,0.16);box-shadow:0 0 0 3px #fff;`;
    root.appendChild(ring);

    const badge = document.createElement('div');
    badge.textContent = `#${stepNum}`;
    badge.style.cssText = `position:fixed;left:${cx + 16}px;top:${Math.max(8, cy - 30)}px;background:#e11d48;color:#fff;font:700 13px/1 monospace;padding:4px 7px;border-radius:999px;box-shadow:0 2px 6px rgba(0,0,0,0.35);`;
    root.appendChild(badge);

    const banner = document.createElement('div');
    banner.textContent = `STEP #${stepNum}: ${label}`;
    banner.style.cssText = 'position:fixed;left:16px;bottom:16px;background:#111;color:#fff;font:600 13px/1.3 monospace;padding:8px 14px;border-radius:6px;border:2px solid #e11d48;box-shadow:0 4px 12px rgba(0,0,0,0.35);';
    root.appendChild(banner);
    document.body.appendChild(root);
  }, { cx, cy, stepNum, label });

  const file = `step-${String(stepNum).padStart(2, '0')}.png`;
  await page.waitForTimeout(300);
  await page.screenshot({ path: path.join(OUT_DIR, file), fullPage: false });
  await page.evaluate(() => document.getElementById('__vellum_walkthrough_overlay')?.remove());

  await page.mouse.click(cx, cy);
  await page.waitForLoadState('networkidle').catch(() => {});
  await page.waitForTimeout(450);

  steps.push({ stepNum, label, expected, file });
}

async function captureState(page, label, expected) {
  const stepNum = steps.length + 1;
  await page.evaluate(({ stepNum, label }) => {
    document.getElementById('__vellum_walkthrough_overlay')?.remove();
    const root = document.createElement('div');
    root.id = '__vellum_walkthrough_overlay';
    root.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
    const banner = document.createElement('div');
    banner.textContent = `STEP #${stepNum}: ${label}`;
    banner.style.cssText = 'position:fixed;left:16px;bottom:16px;background:#111;color:#fff;font:600 13px/1.3 monospace;padding:8px 14px;border-radius:6px;border:2px solid #16a34a;box-shadow:0 4px 12px rgba(0,0,0,0.35);';
    root.appendChild(banner);
    document.body.appendChild(root);
  }, { stepNum, label });

  const file = `step-${String(stepNum).padStart(2, '0')}.png`;
  await page.waitForTimeout(350);
  await page.screenshot({ path: path.join(OUT_DIR, file), fullPage: false });
  await page.evaluate(() => document.getElementById('__vellum_walkthrough_overlay')?.remove());
  steps.push({ stepNum, label, expected, file });
}

async function run() {
  // 1. Simulate real MCP client OAuth 2.1 discovery (RFC 9728 + RFC 8414 + RFC 7591 DCR)
  const unauthResp = await fetch(`${VELLUM_URL}/mcp`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'ping' }),
  });
  if (unauthResp.status !== 401) throw new Error(`Expected 401 on /mcp, got ${unauthResp.status}`);
  const wwwAuth = unauthResp.headers.get('www-authenticate') || '';
  const match = wwwAuth.match(/resource_metadata="([^"]+)"/);
  if (!match) throw new Error(`Missing resource_metadata in WWW-Authenticate: ${wwwAuth}`);

  const prm = await (await fetch(match[1])).json();
  const asMeta = await (await fetch(`${prm.authorization_servers[0]}/.well-known/oauth-authorization-server`)).json();

  const reg = await (await fetch(asMeta.registration_endpoint, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      client_name: 'Claude Desktop',
      redirect_uris: [CALLBACK_URI],
    }),
  })).json();
  const clientId = reg.client_id;
  const verifier = base64url(crypto.randomBytes(32));
  const challenge = base64url(crypto.createHash('sha256').update(verifier).digest());
  const oauthState = base64url(crypto.randomBytes(16));

  // Local callback listener that exchanges the PKCE code and verifies live MCP scopes!
  let issuedAccessToken = null;
  const server = http.createServer(async (req, res) => {
    const u = new URL(req.url, `http://127.0.0.1:${CALLBACK_PORT}`);
    if (u.pathname !== '/callback') {
      res.writeHead(404);
      res.end('not found');
      return;
    }
    const code = u.searchParams.get('code');
    const st = u.searchParams.get('state');
    if (!code || st !== oauthState) {
      res.writeHead(400);
      res.end('invalid callback');
      return;
    }

    const tokResp = await fetch(asMeta.token_endpoint, {
      method: 'POST',
      headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
      body: new URLSearchParams({
        grant_type: 'authorization_code',
        code,
        redirect_uri: CALLBACK_URI,
        client_id: clientId,
        code_verifier: verifier,
      }),
    });
    const tok = await tokResp.json();
    issuedAccessToken = tok.access_token;

    // Live check 1: mcp:read -> ALLOWED
    const listRpc = await (await fetch(`${VELLUM_URL}/mcp`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${issuedAccessToken}`,
      },
      body: JSON.stringify({
        jsonrpc: '2.0',
        id: 1,
        method: 'tools/call',
        params: { name: 'vellum_list_screens', arguments: {} },
      }),
    })).json();
    const readOk = listRpc?.result?.isError !== true;

    // Live check 2: mcp:delete (unchecked!) -> DENIED
    const delRpc = await (await fetch(`${VELLUM_URL}/mcp`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${issuedAccessToken}`,
      },
      body: JSON.stringify({
        jsonrpc: '2.0',
        id: 2,
        method: 'tools/call',
        params: { name: 'vellum_delete_screen', arguments: { slug: 'weather' } },
      }),
    })).json();
    const deleteBlocked = delRpc?.result?.isError === true;
    const deleteMsg = delRpc?.result?.content?.[0]?.text || '';

    if (!readOk || !deleteBlocked) {
      res.writeHead(500);
      res.end(`Scope enforcement failed: readOk=${readOk}, deleteBlocked=${deleteBlocked}`);
      return;
    }

    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end(`<!doctype html><html><body style="font-family:ui-monospace,monospace;max-width:760px;margin:48px auto;padding:24px;background:#f6f6f4;color:#111;">
      <div style="background:#fff;border:2px solid #111;border-radius:6px;padding:24px;">
        <h1 style="margin-top:0;">Claude Desktop — Connected to Vellum MCP</h1>
        <p><strong>Granted Scopes:</strong> <span style="background:#111;color:#fff;padding:2px 8px;border-radius:3px;">${tok.scope}</span></p>
        <p><strong>Token Exchange (PKCE S256):</strong> <span style="color:#166534;font-weight:700;">200 OK</span></p>
        <p><strong>vellum_list_screens (mcp:read):</strong> <span style="color:#166534;font-weight:700;">ALLOWED</span></p>
        <p><strong>vellum_delete_screen (mcp:delete):</strong> <span style="color:#991b1b;font-weight:700;">BLOCKED — ${deleteMsg}</span></p>
      </div>
    </body></html>`);
  });

  await new Promise((resolve) => server.listen(CALLBACK_PORT, '127.0.0.1', resolve));

  const browser = await chromium.launch({ headless: true });
  const videoDir = path.join(OUT_DIR, 'video-raw');
  fs.mkdirSync(videoDir, { recursive: true });
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    recordVideo: { dir: videoDir, size: { width: 1280, height: 800 } },
  });
  const page = await context.newPage();

  try {
    // Enable Chromium virtual WebAuthn passkey authenticator
    const cdp = await context.newCDPSession(page);
    await cdp.send('WebAuthn.enable');
    await cdp.send('WebAuthn.addVirtualAuthenticator', {
      options: {
        protocol: 'ctap2',
        transport: 'internal',
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });

    // Enroll virtual passkey in fresh local Pocket ID before starting OAuth flow
    await page.goto(POCKET_ID_SETUP_URL, { waitUntil: 'networkidle' });
    await page.waitForTimeout(700);
    const codeBtn = page.getByRole('button', { name: /^sign in$/i }).first();
    if (await codeBtn.isVisible({ timeout: 5000 }).catch(() => false)) {
      await codeBtn.click();
      await page.waitForLoadState('networkidle').catch(() => {});
      await page.waitForTimeout(1000);
    }
    await page.goto(`${POCKET_ID_URL}/settings/account`, { waitUntil: 'networkidle' });
    await page.waitForTimeout(700);
    await page.getByRole('button', { name: /add passkey/i }).first().click();
    await page.waitForTimeout(1800);
    await context.clearCookies();

    // Open Vellum OAuth /oauth/authorize URL requesting all 5 scopes (including mcp:delete!)
    const authUrl = new URL(asMeta.authorization_endpoint);
    authUrl.searchParams.set('response_type', 'code');
    authUrl.searchParams.set('client_id', clientId);
    authUrl.searchParams.set('redirect_uri', CALLBACK_URI);
    authUrl.searchParams.set('code_challenge', challenge);
    authUrl.searchParams.set('code_challenge_method', 'S256');
    authUrl.searchParams.set('scope', 'mcp:read mcp:write mcp:alerts mcp:delete');
    authUrl.searchParams.set('state', oauthState);

    await page.goto(authUrl.toString(), { waitUntil: 'networkidle' });
    if (!page.url().startsWith(POCKET_ID_URL)) {
      throw new Error(`Expected redirect to Pocket ID login, got ${page.url()}`);
    }
    await captureState(
      page,
      'MCP Client opened /oauth/authorize -> redirected to Pocket ID Passkey login',
      'Unauthenticated OAuth consent triggers Pocket ID PKCE S256 sign-in first'
    );

    const passkeyBtn = page.getByRole('button', { name: /sign in with passkey/i }).first();
    await annotateAndClick(
      page,
      passkeyBtn,
      'Sign in with WebAuthn Passkey in Pocket ID',
      'Pocket ID authenticates Alex Admin and checks admins group'
    );

    for (let i = 0; i < 3; i++) {
      await page.waitForTimeout(1100);
      if (!page.url().startsWith(POCKET_ID_URL)) break;
      const nextBtn = page
        .getByRole('button', { name: /stay signed in|continue to vellum|authorize|approve|allow/i })
        .first();
      if (await nextBtn.isVisible({ timeout: 3000 }).catch(() => false)) {
        const text = (await nextBtn.innerText()).trim();
        await annotateAndClick(page, nextBtn, `Pocket ID prompt: "${text}"`, 'Returns browser to Vellum OAuth consent');
      } else {
        break;
      }
    }

    // Back on Vellum's OAuth Consent Screen!
    await page.waitForSelector('[data-testid="oauth-consent-panel"]', { timeout: 20000 });
    await captureState(
      page,
      'Vellum MCP OAuth 2.1 Consent Screen (Authorize Claude Desktop)',
      'User sees all granular MCP scopes with destructive badge on mcp:delete'
    );

    // Uncheck destructive `mcp:delete` permission on camera!
    await annotateAndClick(
      page,
      page.locator('[data-testid="chk-scope-mcp:delete"]'),
      'Uncheck destructive mcp:delete permission',
      'mcp:delete excluded while mcp:read, mcp:write, mcp:alerts remain granted'
    );

    // Approve selected permissions!
    await annotateAndClick(
      page,
      page.locator('[data-testid="btn-oauth-approve"]'),
      'Click Approve Selected Permissions',
      'Vellum issues single-use PKCE auth code and redirects back to Claude Desktop'
    );

    await page.waitForURL(`${CALLBACK_URI}*`, { timeout: 15000 });
    await page.waitForTimeout(800);
    await captureState(
      page,
      'Live Scoped MCP Verified: mcp:read ALLOWED, mcp:delete BLOCKED',
      'PKCE S256 token exchanged; server enforces exact user-approved scope subset'
    );

    // Visit Vellum /ui/tokens and revoke the OAuth connection on camera!
    await page.goto(`${VELLUM_URL}/ui/tokens`, { waitUntil: 'networkidle' });
    await page.waitForSelector('[data-testid="oauth-token-row-Claude Desktop"]', { timeout: 10000 });
    await annotateAndClick(
      page,
      page.locator('[data-testid="btn-revoke-oauth-Claude Desktop"]'),
      'Revoke Claude Desktop OAuth connection in /ui/tokens',
      'OAuth token marked revoked in SQLite; subsequent /mcp calls immediately fail 401'
    );
    await page.waitForSelector('[data-testid="oauth-revoked-Claude Desktop"]');

    // Confirm revoked token immediately returns 401 on /mcp
    const afterRevoke = await fetch(`${VELLUM_URL}/mcp`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${issuedAccessToken}`,
      },
      body: JSON.stringify({ jsonrpc: '2.0', id: 9, method: 'ping' }),
    });
    if (afterRevoke.status !== 401) {
      throw new Error(`Expected 401 after OAuth revoke, got ${afterRevoke.status}`);
    }

    await captureState(
      page,
      'Claude Desktop OAuth connection revoked (verified 401 on /mcp)',
      'Instant revocation takes effect immediately'
    );
  } finally {
    const video = page.video();
    await context.close();
    await browser.close();
    server.close();

    let mp4File = null;
    if (video) {
      const webmPath = await video.path();
      const mp4Path = path.join(OUT_DIR, 'walkthrough.mp4');
      try {
        execFileSync(
          'ffmpeg',
          [
            '-y', '-i', webmPath,
            '-c:v', 'libx264', '-pix_fmt', 'yuv420p',
            '-movflags', '+faststart', '-vf', 'scale=1280:-2',
            mp4Path,
          ],
          { stdio: 'pipe' }
        );
        mp4File = 'walkthrough.mp4';
      } catch (err) {
        console.warn('ffmpeg failed:', err.message);
      }
    }

    const lines = [
      '## MCP OAuth 2.1 + Pocket ID Consent Walkthrough Proof',
      '',
      '### Step-by-Step Annotated Walkthrough',
      '',
      '| Step | Action | Expected Result | Screenshot |',
      '| :---: | --- | --- | :---: |',
    ];
    for (const s of steps) {
      lines.push(`| #${s.stepNum} | ${s.label} | ${s.expected} | ![Step ${s.stepNum}](./${s.file}) |`);
    }
    if (mp4File) {
      lines.push('', '### End-to-End Recorded Video', '');
    }
    fs.writeFileSync(path.join(OUT_DIR, 'walkthrough.md'), lines.join('\n'), 'utf8');
    console.log(`OAuth walkthrough complete: ${steps.length} steps (+ ${mp4File})`);
  }
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
