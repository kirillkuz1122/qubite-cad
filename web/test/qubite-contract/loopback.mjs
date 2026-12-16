import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { readFile, readdir } from 'node:fs/promises';
import { createServer } from 'node:http';
import path from 'node:path';

export const A = '00000000-0000-4000-8000-000000000001';
export const B = '00000000-0000-4000-8000-000000000002';
export const titleA = 'Фикстура CAD · только А · монтажная пластина';
export const titleB = 'Фикстура CAD · только Б · монтажная пластина';
const csrf = 'fixture-csrf-not-a-user-token';
const MAX_BODY = 96 * 1024;
const mime = {
  '.css': 'text/css', '.js': 'text/javascript', '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
};
const html = '<!doctype html><html lang="ru"><head><meta charset="utf-8">' +
  '<meta name="viewport" content="width=device-width,initial-scale=1"><title>CAD host contract</title>' +
  '<link rel="stylesheet" href="/browser.css"></head><body><div id="root"></div>' +
  '<script type="module" src="/browser.js"></script></body></html>';

function runWorker(worker, cwd, job, signal) {
  const input = JSON.stringify(job);
  assert.ok(Buffer.byteLength(input) <= MAX_BODY, 'Fixture exceeded worker input budget');
  return new Promise((resolve, reject) => {
    const child = execFile(worker, [], { cwd, signal, timeout: 15_000, maxBuffer: 4 * 1024 * 1024 },
      (error, stdout) => {
        if (error) return reject(error);
        try {
          const reply = JSON.parse(stdout);
          if (reply.version !== 1) throw Error('Unexpected worker contract version');
          resolve(reply);
        } catch (badReply) { reject(badReply); }
      });
    child.stdin.on('error', () => {});
    child.stdin.end(input);
  });
}

async function body(req) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size <= MAX_BODY) chunks.push(chunk);
  }
  if (!size || size > MAX_BODY) throw Error('Outside fixture input budget');
  return JSON.parse(Buffer.concat(chunks).toString('utf8'));
}

// Controllable, one-shot delays verify actual network aborts rather than trusting a flag.
export function deferred() {
  let resolve;
  const promise = new Promise((done) => { resolve = done; });
  return { promise, resolve };
}
export function hold() {
  return { entered: deferred(), disconnected: deferred(), release: deferred() };
}

export async function startFixture({ out, sourceWeb, worker, cwd, csp, seedPath }) {
  const part = JSON.parse(await readFile(seedPath, 'utf8'));
  const saved = new Map();
  for (const [id, name] of [['mount-a', titleA], ['mount-b', titleB]]) {
    const ready = await runWorker(worker, cwd, {
      version: 1, action: { id: 'document.open' }, document: JSON.stringify({ ...part, name }),
    });
    assert.equal(ready.name, name);
    saved.set(id, { document: ready.document, revision: id + ':0' });
  }
  const allowed = new Map();
  for (const name of await readdir(out)) allowed.set('/' + name, path.join(out, name));
  for (const name of await readdir(path.join(sourceWeb, 'assets'))) {
    if (name.endsWith('.svg')) allowed.set('/assets/' + name, path.join(sourceWeb, 'assets', name));
  }
  const state = {
    active: A, read: false, write: false, grantStatus: null,
    queues: { grant: null, save: null, load: null },
    kernelCalls: 0, writes: 0, mismatches: 0, saved, requests: [],
  };
  function json(res, status, value) {
    if (res.destroyed) return;
    res.writeHead(status, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify(value));
  }
  const fail = (res, status, error, message) => json(res, status, { error, message });
  const catalogStatus = () => state.grantStatus ?? (state.read ? 'available' : 'locked');
  const authorized = (named, id, write = false) =>
    named === state.active && catalogStatus() === 'available' && state.read &&
    (!write || state.write) && (named === A || id === 'mount-b');
  async function waitAt(kind, res, details) {
    const gate = state.queues[kind];
    if (!gate) return;
    state.queues[kind] = null;
    res.once('close', () => { if (!res.writableEnded) gate.disconnected.resolve(details); });
    gate.entered.resolve(details);
    await gate.release.promise;
  }

  let base;
  const server = createServer(async (req, res) => {
    try {
      if (req.headers.host !== new URL(base).host) return res.writeHead(403).end();
      res.setHeader('Cache-Control', 'no-store');
      res.setHeader('Content-Security-Policy', csp);
      const url = new URL(req.url, base);
      if (!url.pathname.startsWith('/api/')) {
        if (req.method !== 'GET') return res.writeHead(405).end();
        if (url.pathname === '/' || /^\/cad\/mount-[ab]$/.test(url.pathname)) {
          res.writeHead(200, {
            'Content-Type': 'text/html; charset=utf-8',
            'Set-Cookie': 'qubite_csrf=' + csrf + '; Path=/; SameSite=Lax',
          });
          return res.end(html);
        }
        if (!allowed.has(url.pathname)) return res.writeHead(404).end();
        const asset = allowed.get(url.pathname);
        res.writeHead(200, { 'Content-Type': mime[path.extname(asset)] });
        return res.end(await readFile(asset));
      }

      // Auth decisions are intentionally simulated here; these aren't the Qubite Rust middleware.
      const named = req.headers['x-qubite-account'];
      state.requests.push({ url: url.pathname, method: req.method, named, csrf: req.headers['x-csrf-token'] });
      if (!named) return fail(res, 400, 'account_required', 'Тест требует заголовок аккаунта.');
      if (named !== state.active) {
        state.mismatches += 1;
        return fail(res, 409, 'account_mismatch', 'В браузере уже вошёл другой аккаунт.');
      }
      if (req.method !== 'GET' &&
          (req.headers.origin !== base || req.headers['x-csrf-token'] !== csrf ||
           !req.headers['content-type']?.startsWith('application/json'))) {
        return fail(res, 403, 'csrf_failed', 'Тест требует origin и CSRF хоста.');
      }
      if (url.pathname === '/api/modules/cad' && req.method === 'GET') {
        await waitAt('grant', res, named);
        if (named !== state.active) return fail(res, 409, 'account_mismatch', 'Аккаунт изменился.');
        const status = catalogStatus();
        const read = status === 'available' && state.read;
        return json(res, 200, { id: 'cad', title: 'CAD', status, flags: {
          read, write: read && state.write, manage: false, ai: false,
        } });
      }
      const match = /^\/api\/v1\/cad\/projects\/(mount-[ab])(\/kernel)?$/.exec(url.pathname);
      if (!match) return fail(res, 404, 'not_found', 'Проект не найден.');
      const [, id, kernel] = match;
      if (!authorized(named, id)) return fail(res, 404, 'not_found', 'Проект не найден.');
      if (req.method === 'GET' && !kernel) {
        await waitAt('load', res, id);
        if (!authorized(named, id)) return fail(res, 404, 'not_found', 'Проект не найден.');
        return json(res, 200, saved.get(id));
      }
      if (kernel && req.method === 'POST') {
        const job = await body(req);
        const action = job?.action?.id;
        if (!['transport.describe', 'document.open', 'solid.extrude'].includes(action)) {
          return fail(res, 400, 'invalid_action', 'Нет такой команды.');
        }
        if (!authorized(named, id, action === 'solid.extrude')) {
          return fail(res, 403, 'module_not_granted', 'Команда не разрешена.');
        }
        state.kernelCalls += 1;
        const controller = new AbortController();
        res.once('close', () => { if (!res.writableEnded) controller.abort(); });
        const reply = await runWorker(worker, cwd, job, controller.signal);
        if (!authorized(named, id, action === 'solid.extrude')) {
          return fail(res, 403, 'module_not_granted', 'Право отозвано.');
        }
        return json(res, 200, reply);
      }
      if (!kernel && req.method === 'PUT') {
        if (!authorized(named, id, true)) return fail(res, 403, 'module_not_granted', 'Нет права записать.');
        const snapshot = await body(req);
        await waitAt('save', res, id);
        if (res.destroyed) return;
        if (!authorized(named, id, true)) return fail(res, 403, 'module_not_granted', 'Право отозвано.');
        if (snapshot?.expectedRevision !== saved.get(id).revision) {
          return fail(res, 409, 'revision_conflict', 'Проект изменился в другой вкладке.');
        }
        if (typeof snapshot.document !== 'string') return fail(res, 400, 'invalid_document', 'Нет документа.');
        const open = await runWorker(worker, cwd, { version: 1, action: { id: 'document.open' }, document: snapshot.document });
        if (res.destroyed) return;
        if (open.error) return fail(res, 400, 'invalid_document', open.error);
        // In-memory simulation: check again after the asynchronous kernel analysis.
        if (!authorized(named, id, true)) return fail(res, 403, 'module_not_granted', 'Право отозвано.');
        if (snapshot.expectedRevision !== saved.get(id).revision) {
          return fail(res, 409, 'revision_conflict', 'Проект изменился в другой вкладке.');
        }
        const revision = id + ':' + (++state.writes);
        saved.set(id, { document: open.document, revision });
        return json(res, 200, { revision });
      }
      return fail(res, 405, 'method_not_allowed', 'Нет такого метода.');
    } catch {
      if (res.headersSent) res.destroy();
      else fail(res, 400, 'fixture_error', 'Не удалось выполнить запрос фикстуры.');
    }
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  base = 'http://127.0.0.1:' + server.address().port;
  return { base, server, state };
}
