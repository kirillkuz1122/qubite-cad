import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { access, mkdtemp, readFile, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { chromium } from 'playwright';
import { A, B, hold, startFixture, titleA, titleB } from './loopback.mjs';

const pin = '49baf61d043b9c5794491890871c7740588d045f';
const here = fileURLToPath(new URL('.', import.meta.url));
const sourceWeb = path.resolve(here, '../..');
const required = (name) => {
  assert.ok(process.env[name], name + ' is required; see README.md');
  return path.resolve(process.env[name]);
};
const parent = required('QUBITE_HOST_SOURCE');
const worker = required('QUBITE_WEB_COMMAND');
const browserPath = required('QUBITE_TEST_BROWSER_PATH');
const git = (...args) => execFileSync('git', ['-C', parent, ...args], { encoding: 'utf8' }).trim();
assert.equal(git('rev-parse', 'HEAD'), pin, 'Use the exact pinned read-only Qubite checkout');
assert.equal(git('status', '--porcelain', '--untracked-files=no'), '', 'Use an unaltered Qubite source checkout');
const actual = new Map(Object.entries({
  '@qubite/api-client': 'packages/api-client/src/index.ts',
  '@qubite/ui': 'packages/ui/src/index.ts',
  '@qubite/ui/styles.css': 'packages/ui/src/styles.css',
  '@qubite/motion': 'packages/motion/src/index.ts',
  '@pinned/EdgeBack': 'apps/web/src/app/EdgeBack.tsx',
  '@pinned/app-history': 'apps/web/src/app/app-history.ts',
  '@pinned/app.css': 'apps/web/src/app/app.css',
}));
const caddyPath = 'deploy/pi/qubite.caddy';
await Promise.all([...actual.values(), caddyPath].map((name) => access(path.join(parent, name))));
const csp = /^\s*Content-Security-Policy "([^"]+)"/m.exec(await readFile(path.join(parent, caddyPath), 'utf8'))?.[1];
assert.ok(csp, 'Real Qubite CSP could not be located');

const tmp = await mkdtemp(path.join(os.tmpdir(), 'qcad-host-contract-'));
const out = path.join(tmp, 'static');
let fixture;
let browser;
let stage = 'build pinned host imports';
const log = (message) => { stage = message; console.log('fixture:', message); };
function bounded(promise, label, ms = 7000) {
  let timeout;
  return Promise.race([promise, new Promise((_, reject) => {
    timeout = setTimeout(() => reject(Error('Timed out waiting for ' + label)), ms);
  })]).finally(() => clearTimeout(timeout));
}

try {
  const bundle = await build({
    absWorkingDir: here, entryPoints: ['browser.tsx'], outdir: out, bundle: true, format: 'esm',
    jsx: 'automatic', define: { 'process.env.NODE_ENV': '"production"' }, target: 'es2022',
    nodePaths: [path.join(here, 'node_modules')], metafile: true, loader: { '.woff2': 'file' },
    logLevel: 'warning',
    plugins: [{ name: 'pinned-local-qubite', setup(builder) {
      // Pinned upstream has both Command.tsx and command.ts. Resolve the intended
      // lowercase module explicitly rather than letting the test bundler pick by case.
      builder.onResolve({ filter: /^\.\/command$/ }, ({ resolveDir }) => {
        if (resolveDir === path.join(parent, 'packages/ui/src')) {
          return { path: path.join(resolveDir, 'command.ts') };
        }
      });
      builder.onResolve({ filter: /^@(qubite|pinned)\// }, ({ path: name }) => {
        assert.ok(actual.has(name), 'Unexpected Qubite fixture import: ' + name);
        return { path: path.join(parent, actual.get(name)) };
      });
    } }],
  });
  const imported = new Set(Object.keys(bundle.metafile.inputs).map((name) => path.resolve(here, name)));
  for (const [name, file] of actual) assert.ok(imported.has(path.join(parent, file)), 'Not really bundled: ' + name);

  fixture = await startFixture({
    out, sourceWeb, worker, cwd: tmp, csp,
    seedPath: path.join(sourceWeb, 'test/fixtures/desktop-circle-part.json'),
  });
  const { base, state } = fixture;
  browser = await chromium.launch({
    executablePath: browserPath,
    args: ['--enable-unsafe-swiftshader', '--use-angle=swiftshader'],
  });
  const errors = [];
  const outside = [];
  const cspViolations = [];
  async function tab(options) {
    const context = await browser.newContext(options);
    const page = await context.newPage();
    page.on('pageerror', (e) => errors.push(String(e)));
    page.on('console', (msg) => {
      if (/violates.*Content Security Policy/i.test(msg.text())) cspViolations.push(msg.text());
    });
    page.on('request', (r) => {
      if (!r.url().startsWith(base + '/') && !r.url().startsWith('blob:' + base + '/')) outside.push(r.url());
    });
    page.setDefaultTimeout(7000);
    return { context, page };
  }

  const desktop = await tab({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
  const { page } = desktop;
  const surface = (p) => p.getByTestId('cad-surface');
  const action = (p, id) => p.locator('button[data-action="' + id + '"]');
  const model = (p, name) => surface(p).getByText(name, { exact: true }).first().waitFor();
  const refresh = (p) => p.evaluate(() => window.fixture.refreshGrant());
  const status = (p, label) => p.waitForFunction((text) =>
    document.querySelector('[data-testid="cad-surface"] [data-field="status"]')?.textContent.includes(text), label);
  const dirty = (p, expected) => p.waitForFunction((want) =>
    document.querySelector('[data-testid="cad-surface"]')?.dataset.dirty === want, String(expected));
  async function editHeight(p, mm) {
    await action(p, 'extrude').click();
    await p.locator('[name="height_mm"]').fill(String(mm));
    await surface(p).locator('form button[type="submit"]').click();
    await surface(p).getByText(mm + ' мм', { exact: true }).waitFor();
    await dirty(p, true);
  }
  const navigate = (p, label) => p.getByRole('link', { name: label, exact: true }).click();

  log('no live grant, no mount or worker; live read-only can render native OCCT geometry');
  const first = hold();
  state.queues.grant = first;
  state.read = true;
  await page.goto(base + '/cad/mount-a');
  assert.equal(await bounded(first.entered.promise, 'initial catalog query'), A);
  assert.equal(await surface(page).getAttribute('data-grant'), 'pending');
  assert.equal(await page.locator('.cad-workbench').count(), 0);
  assert.equal(state.kernelCalls, 0);
  state.grantStatus = 'preparing';
  first.release.resolve();
  await page.getByText('Модуль CAD ещё готовится.', { exact: true }).waitFor();
  assert.equal(await page.locator('.cad-workbench').count(), 0);
  assert.equal(state.kernelCalls, 0);
  state.grantStatus = null;
  await refresh(page);
  await model(page, titleA);
  await page.locator('canvas[data-rendered]').waitFor();
  assert.ok(await action(page, 'extrude').isDisabled());
  assert.ok(await action(page, 'save').isDisabled());
  assert.equal(await page.locator('input[type="file"], [data-action="export"]').count(), 0);

  log('real client headers and CAS 409 distinct from account_mismatch');
  state.write = true;
  await refresh(page);
  await editHeight(page, 7);
  state.saved.get('mount-a').revision = 'mount-a:changed-by-peer';
  await action(page, 'save').click();
  await status(page, 'Проект изменился в другой вкладке.');
  await dirty(page, true);
  assert.equal(state.writes, 0);
  assert.equal(await page.evaluate(() => window.fixture.mismatches()), 0);
  assert.ok(state.requests.some((r) => r.method === 'PUT' && r.csrf === 'fixture-csrf-not-a-user-token' && r.named === A));

  await page.reload();
  await model(page, titleA);
  await editHeight(page, 8);
  await action(page, 'save').click();
  await status(page, 'Проект сохранён в Qubite.');
  await dirty(page, false);
  const accepted = { ...state.saved.get('mount-a') };
  assert.equal(state.writes, 1);
  assert.match(accepted.document, /"height":\s*8(?:\.0)?\b/);

  log('write revocation cancels an actual in-flight PUT and read revocation removes model DOM');
  await editHeight(page, 9);
  const saving = hold();
  state.queues.save = saving;
  await action(page, 'save').click();
  assert.equal(await bounded(saving.entered.promise, 'in-flight PUT'), 'mount-a');
  state.write = false;
  await refresh(page);
  assert.equal(await bounded(saving.disconnected.promise, 'aborted PUT'), 'mount-a');
  saving.release.resolve();
  assert.deepEqual(state.saved.get('mount-a'), accepted);
  assert.ok(await action(page, 'save').isDisabled());
  await model(page, titleA);
  state.read = false;
  await refresh(page);
  await page.getByText('У этой учётной записи нет доступа к CAD.', { exact: true }).waitFor();
  assert.equal(await page.locator('.cad-workbench, canvas').count(), 0);
  assert.ok(!(await page.locator('body').innerText()).includes(titleA));

  log('project switch aborts previous load; mismatch clears identity and renders different account only after selection');
  state.read = true;
  const reading = hold();
  state.queues.load = reading;
  await refresh(page);
  assert.equal(await bounded(reading.entered.promise, 'old project load'), 'mount-a');
  await navigate(page, 'Кронштейн Б');
  assert.equal(await bounded(reading.disconnected.promise, 'aborted old project load'), 'mount-a');
  reading.release.resolve();
  await model(page, titleB);
  assert.ok(!(await page.locator('body').innerText()).includes(titleA));
  state.active = B;
  await refresh(page);
  await page.getByTestId('signed-out').waitFor();
  assert.equal(state.mismatches, 1);
  assert.equal(await page.evaluate(() => window.fixture.mismatches()), 1);
  assert.ok(!(await page.locator('body').innerText()).includes(titleB));
  await page.evaluate((identity) => window.fixture.selectAccount(identity), B);
  await model(page, titleB);
  assert.ok(state.requests.some((r) => r.method === 'GET' && r.named === B && r.url.endsWith('/mount-b')));
  await navigate(page, 'Кронштейн А');
  await status(page, 'Проект не найден.');
  assert.ok(await action(page, 'extrude').isDisabled());
  assert.ok(await action(page, 'save').isDisabled());
  assert.ok(!(await page.locator('body').innerText()).includes(titleA));
  assert.ok(!(await page.locator('body').innerText()).includes(titleB));
  await desktop.context.close();

  log('360px: actual host font, palette, reduced motion and redacted EdgeBack');
  state.active = A;
  const mobile = await tab({
    viewport: { width: 360, height: 780 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true,
    colorScheme: 'dark', reducedMotion: 'no-preference',
  });
  const phone = mobile.page;
  await phone.goto(base + '/');
  await navigate(phone, 'Кронштейн А');
  await model(phone, titleA);
  await phone.locator('canvas[data-rendered]').waitFor();
  await phone.locator('canvas').scrollIntoViewIfNeeded();
  const geometry = await phone.evaluate(async () => {
    const workbench = document.querySelector('.cad-workbench');
    const computed = getComputedStyle(workbench);
    const host = getComputedStyle(document.documentElement);
    const face = await document.fonts.load('400 13px "Qubite Fira"', 'Геометрия');
    return {
      width: document.documentElement.scrollWidth,
      canvasX: workbench.querySelector('canvas').getBoundingClientRect().left,
      font: computed.fontFamily, themeFont: host.getPropertyValue('--q-text').trim(),
      panel: computed.getPropertyValue('--cad-panel').trim(),
      themePanel: host.getPropertyValue('--q-panel').trim(),
      loaded: face.length > 0 && face.every((f) => f.status === 'loaded'),
      transition: getComputedStyle(workbench.querySelector('[data-field="status"]')).transitionDuration,
    };
  });
  assert.ok(geometry.width <= 360, 'horizontal overflow');
  assert.ok(geometry.canvasX >= 49, 'CAD consumed the host edge strip');
  assert.match(geometry.font, /Qubite Fira/);
  assert.match(geometry.themeFont, /Qubite Fira/);
  assert.equal(geometry.panel, geometry.themePanel);
  assert.ok(geometry.loaded, 'real Cyrillic font asset did not load');
  assert.equal(geometry.transition, '2s', 'reduced-motion sentinel is not measuring real CSS');
  await phone.getByRole('button', { name: 'Меньше движения' }).click();
  await phone.waitForFunction(() => document.documentElement.dataset.motion === 'less');
  assert.equal(await phone.locator('[data-field="status"]').evaluate((e) => getComputedStyle(e).transitionDuration), '0s');
  await phone.getByRole('button', { name: 'Светлая тема' }).click();
  await phone.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  assert.notEqual(await phone.locator('.cad-workbench').evaluate((e) => getComputedStyle(e).getPropertyValue('--cad-panel').trim()), geometry.panel);
  assert.deepEqual(await phone.evaluate(() => window.fixture.edge), [24, 48]);

  await navigate(phone, 'Главная');
  await phone.getByRole('heading', { name: 'Qubite · контракт модуля' }).waitFor();
  assert.ok(!(await phone.locator('body').innerText()).includes(titleA));
  const cdp = await mobile.context.newCDPSession(phone);
  const mainBox = await phone.locator('.fixture-main').boundingBox();
  const y = Math.ceil(mainBox.y + 110);
  const touch = (type, x) => cdp.send('Input.dispatchTouchEvent', {
    type, touchPoints: x == null ? [] : [{ x, y, id: 1 }],
  });
  await touch('touchStart', 34);
  for (const x of [60, 88, 122, 158, 198, 236]) await touch('touchMove', x);
  const preview = phone.locator('.edge-back-preview');
  await preview.locator('[data-testid="redacted-preview"]').waitFor({ state: 'attached' });
  assert.match(await preview.textContent(), /Предпросмотр без данных проекта/);
  assert.ok(!(await preview.textContent()).includes(titleA));
  assert.ok(!(await preview.textContent()).includes(titleB));
  assert.equal(await preview.locator('canvas, input, .cad-workbench').count(), 0);
  assert.equal(await phone.evaluate(([a, b]) => {
    const data = JSON.stringify([localStorage, sessionStorage]);
    return data.includes(a) || data.includes(b) || data.includes('qubite-cad-document');
  }, [titleA, titleB]), false);
  await touch('touchEnd');
  await phone.waitForURL(base + '/cad/mount-a');
  await model(phone, titleA);
  await phone.evaluate(() => window.history.back());
  await phone.waitForURL(base + '/');
  assert.equal(await phone.locator('.cad-workbench').count(), 0);
  assert.deepEqual(outside, []);
  assert.deepEqual(cspViolations, []);
  assert.deepEqual(errors, []);
  console.log('PASS: pinned actual Qubite imports + real Chromium/OCCT, synthetic auth only; no off-origin requests.');
} catch (error) {
  console.error('Failed at:', stage);
  throw error;
} finally {
  await browser?.close();
  if (fixture) {
    fixture.server.closeAllConnections();
    await new Promise((resolve) => fixture.server.close(resolve));
  }
  await rm(tmp, { recursive: true, force: true });
}
