import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { chromium } from 'playwright';

const VELLUM_URL = (process.env.VELLUM_URL || 'http://127.0.0.1:2300').replace(/\/$/, '');
const POCKET_ID_URL = (process.env.POCKET_ID_URL || '').replace(/\/$/, '');
const POCKET_ID_SETUP_URL = process.env.POCKET_ID_SETUP_URL || '';
const OUT_DIR = path.resolve(process.env.OUT_DIR || '.artifacts/walkthrough');
const MODE = process.env.WALKTHROUGH_MODE || (POCKET_ID_URL ? 'pocket-id' : 'ui');

fs.mkdirSync(OUT_DIR, { recursive: true });

const steps = [];

/**
 * Draws a crisp numbered click indicator (#N ring + caption banner) on the live
 * page BEFORE triggering the click, captures the pre-click frame, then removes
 * the overlay so click targets that navigate or disappear remain proven.
 */
async function annotateAndClick(page, locator, label, expected) {
  await locator.waitFor({ state: 'visible', timeout: 15000 });
  await locator.scrollIntoViewIfNeeded();
  const box = await locator.boundingBox();
  if (!box) throw new Error(`Could not resolve bounding box for step: ${label}`);

  const stepNum = steps.length + 1;
  const cx = box.x + box.width / 2;
  const cy = box.y + box.height / 2;

  await page.evaluate(({ cx, cy, stepNum, label }) => {
    const existing = document.getElementById('__vellum_walkthrough_overlay');
    if (existing) existing.remove();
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
  await page.waitForTimeout(250);
  await page.screenshot({ path: path.join(OUT_DIR, file), fullPage: false });
  await page.evaluate(() => document.getElementById('__vellum_walkthrough_overlay')?.remove());

  await page.mouse.click(cx, cy);
  await page.waitForLoadState('networkidle').catch(() => {});
  await page.waitForTimeout(350);

  steps.push({ stepNum, label, expected, file });
  return file;
}

async function captureState(page, label, expected) {
  const stepNum = steps.length + 1;
  await page.evaluate(({ stepNum, label }) => {
    const existing = document.getElementById('__vellum_walkthrough_overlay');
    if (existing) existing.remove();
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
  await page.waitForTimeout(250);
  await page.screenshot({ path: path.join(OUT_DIR, file), fullPage: false });
  await page.evaluate(() => document.getElementById('__vellum_walkthrough_overlay')?.remove());
  steps.push({ stepNum, label, expected, file });
  return file;
}

async function run() {
  const browser = await chromium.launch({ headless: true });
  const videoDir = path.join(OUT_DIR, 'video-raw');
  fs.mkdirSync(videoDir, { recursive: true });

  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    recordVideo: { dir: videoDir, size: { width: 1280, height: 800 } },
  });
  const page = await context.newPage();

  // Enable virtual WebAuthn passkey authenticator via Chromium CDP for real Pocket ID E2E.
  if (MODE === 'pocket-id') {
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

    if (POCKET_ID_SETUP_URL) {
      // One-time passkey enrollment on the fresh local Pocket ID container before OIDC login.
      console.log('Enrolling virtual WebAuthn passkey via Pocket ID setup URL...');
      await page.goto(POCKET_ID_SETUP_URL, { waitUntil: 'networkidle' });
      await page.waitForTimeout(800);
      const signInCodeBtn = page.getByRole('button', { name: /^sign in$/i }).first();
      if (await signInCodeBtn.isVisible({ timeout: 5000 }).catch(() => false)) {
        await signInCodeBtn.click();
        await page.waitForLoadState('networkidle').catch(() => {});
        await page.waitForTimeout(1200);
      }
      await page.goto(`${POCKET_ID_URL}/settings/account`, { waitUntil: 'networkidle' });
      await page.waitForTimeout(800);
      const addPasskeyBtn = page.getByRole('button', { name: /add passkey/i }).first();
      if (await addPasskeyBtn.isVisible({ timeout: 8000 }).catch(() => false)) {
        await addPasskeyBtn.click();
        await page.waitForTimeout(2000);
        console.log('Virtual passkey enrolled in Pocket ID! URL:', page.url());
      } else {
        throw new Error(`Add Passkey button not visible on /settings/account (URL: ${page.url()})`);
      }
      // Clear Pocket ID session cookies so Vellum OIDC flow exercises real passkey sign-in!
      await context.clearCookies();
    }
  }

  // Navigate to Vellum Admin UI root
  await page.goto(`${VELLUM_URL}/`, { waitUntil: 'networkidle' });

  if (MODE === 'pocket-id') {
    // Assert Vellum redirected unauthenticated visitor to Pocket ID authorization screen
    const currentUrl = page.url();
    if (!currentUrl.startsWith(POCKET_ID_URL)) {
      throw new Error(`Expected redirect to Pocket ID (${POCKET_ID_URL}), got ${currentUrl}`);
    }
    await captureState(
      page,
      'Unauthenticated GET / redirected to Pocket ID OIDC (PKCE S256)',
      `Browser redirected to ${POCKET_ID_URL} authorize endpoint`
    );

    // Click Pocket ID Sign In / Passkey / Authorize button(s)
    const authBtn = page
      .getByRole('button', { name: /authenticate|sign in|passkey|authorize|continue/i })
      .first();
    await annotateAndClick(
      page,
      authBtn,
      'Authenticate with Virtual WebAuthn Passkey in Pocket ID',
      'Pocket ID completes passkey challenge and redirects back to Vellum /auth/callback'
    );

    // Step through any post-passkey Pocket ID prompts ("Stay signed in?", consent/approve)
    for (let attempt = 0; attempt < 3; attempt++) {
      await page.waitForTimeout(1200);
      if (!page.url().startsWith(POCKET_ID_URL)) break;
      const btnTexts = await page.locator('button').allInnerTexts().catch(() => []);
      console.log(`Post-passkey Pocket ID step ${attempt + 1}:`, page.url(), 'buttons:', btnTexts);
      const nextBtn = page
        .getByRole('button', {
          name: /stay signed in|authorize|approve|accept|allow|confirm|continue|sign in/i,
        })
        .first();
      if (await nextBtn.isVisible({ timeout: 3000 }).catch(() => false)) {
        const text = (await nextBtn.innerText()).trim();
        await annotateAndClick(
          page,
          nextBtn,
          `Pocket ID prompt: "${text}"`,
          'Advances Pocket ID interaction toward /auth/callback'
        );
      } else {
        break;
      }
    }

    // Wait for redirect back to Vellum Admin UI
    try {
      await page.waitForURL(`${VELLUM_URL}/**`, { timeout: 20000 });
    } catch (e) {
      console.error('Stuck at URL:', page.url());
      console.error('Body snippet:', (await page.innerText('body').catch(() => '')).slice(0, 600));
      await page.screenshot({ path: path.join(OUT_DIR, 'debug-stuck.png') }).catch(() => {});
      throw e;
    }
    await page.waitForSelector('[data-testid="screens-gallery"]', { timeout: 15000 });
    const hasDevBanner = await page.locator('[data-testid="dev-auth-banner"]').count();
    if (hasDevBanner !== 0) {
      throw new Error('Unexpected dev-auth-banner in OIDC mode');
    }
    const adminUser = (await page.locator('[data-testid="admin-user"]').textContent())?.trim();
    await captureState(
      page,
      `Authenticated in Vellum Admin UI via Pocket ID (${adminUser})`,
      'HttpOnly SameSite=Lax session cookie issued; live e-ink gallery rendered without dev banner'
    );
  } else {
    await page.waitForSelector('[data-testid="screens-gallery"]', { timeout: 15000 });
    await captureState(
      page,
      'Vellum Operational Admin UI — Live E-Ink Gallery',
      'All seeded presets rendered as crisp 800x480 e-ink previews'
    );
  }

  // Operational flow 1: Pin & Clear Alert
  await annotateAndClick(
    page,
    page.locator('[data-testid="toggle-pin-alert"]'),
    'Expand Pin Alert form',
    'Pin Alert form opens inline'
  );
  await page.fill('[data-testid="input-alert-key"]', 'ops:walkthrough');
  await page.fill('[data-testid="input-alert-title"]', 'Planned Maintenance');
  await page.fill('[data-testid="input-alert-message"]', 'Switch reboot in 5 minutes');
  await page.selectOption('[data-testid="select-alert-severity"]', 'critical');
  await annotateAndClick(
    page,
    page.locator('[data-testid="btn-pin-alert"]'),
    'Submit Critical Alert Pin',
    'Active Alerts banner displays critical alert pin with Clear button'
  );
  await page.waitForSelector('[data-testid="alert-item-ops:walkthrough"]');

  await annotateAndClick(
    page,
    page.locator('[data-testid="btn-clear-alert-ops:walkthrough"]'),
    'Clear Active Alert',
    'Alert cleared; banner returns to 0 active alerts'
  );
  await page.waitForSelector('[data-testid="flash-ok"]');

  // Operational flow 2: Devices & Playlists
  await annotateAndClick(
    page,
    page.locator('[data-testid="nav-devices"]'),
    'Navigate to Devices & Playlists',
    'Devices registration, telemetry sparklines, and playlist editor rendered'
  );
  await page.fill('[data-testid="input-device-name"]', 'Desk TRMNL OG');
  await page.fill('[data-testid="input-device-mac"]', 'AA:BB:CC:DD:EE:01');
  await annotateAndClick(
    page,
    page.locator('[data-testid="btn-register-device"]'),
    'Register TRMNL Device',
    'Device registered and one-time API key displayed'
  );
  await page.waitForSelector('[data-testid="created-device-key"]');

  // Operational flow 3: Scoped MCP Token creation
  await annotateAndClick(
    page,
    page.locator('[data-testid="nav-tokens"]'),
    'Navigate to Scoped Tokens',
    'Webhook & MCP token manager rendered'
  );
  await page.fill('[data-testid="input-token-name"]', 'home-agent-mcp');
  await page.selectOption('[data-testid="select-token-scope"]', 'mcp');
  await annotateAndClick(
    page,
    page.locator('[data-testid="btn-create-token"]'),
    'Create Scoped MCP Token',
    'One-time bearer token displayed and SHA-256 hash stored'
  );
  await page.waitForSelector('[data-testid="created-token-box"]');

  // Operational flow 4: Sign out (in OIDC mode)
  if (MODE === 'pocket-id') {
    await annotateAndClick(
      page,
      page.locator('[data-testid="btn-logout"]'),
      'Sign out of Vellum Admin UI',
      'Session deleted from oidc_sessions and browser redirected to Pocket ID login'
    );
    await page.waitForTimeout(800);
    await captureState(
      page,
      'Signed out — redirected back to Pocket ID OIDC login',
      'Unauthenticated session cannot access Admin UI'
    );
  }

  const video = page.video();
  await context.close();
  await browser.close();

  // Convert Playwright WebM to H.264 MP4 for native GitHub PR inline playback.
  let mp4File = null;
  if (video) {
    const webmPath = await video.path();
    const mp4Path = path.join(OUT_DIR, 'walkthrough.mp4');
    try {
      execFileSync(
        'ffmpeg',
        [
          '-y',
          '-i',
          webmPath,
          '-c:v',
          'libx264',
          '-pix_fmt',
          'yuv420p',
          '-movflags',
          '+faststart',
          '-vf',
          'scale=1280:-2',
          mp4Path,
        ],
        { stdio: 'pipe' }
      );
      mp4File = 'walkthrough.mp4';
    } catch (err) {
      console.warn('ffmpeg MP4 conversion skipped:', err.message);
    }
  }

  const lines = [
    `## UI & OIDC Walkthrough Proof (\`${MODE}\`)`,
    '',
  ];
  lines.push(
    '### Step-by-Step Annotated Walkthrough',
    '',
    '| Step | Action | Expected Result | Screenshot |',
    '| :---: | --- | --- | :---: |'
  );
  for (const s of steps) {
    lines.push(`| #${s.stepNum} | ${s.label} | ${s.expected} | ![Step ${s.stepNum}](./${s.file}) |`);
  }
  if (mp4File) {
    lines.push('', '### End-to-End Recorded Video', '', `<!-- Attached via gh --attach ${mp4File} -->`);
  }
  lines.push('');

  const mdPath = path.join(OUT_DIR, 'walkthrough.md');
  fs.writeFileSync(mdPath, lines.join('\n'), 'utf8');
  console.log(`Walkthrough complete: ${steps.length} steps -> ${mdPath}${mp4File ? ` (+ ${mp4File})` : ''}`);
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
