// Shared helpers for the black-box tests: mock inference servers + real router/dashboard processes.
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, type ChildProcess } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
export const here = path.dirname(fileURLToPath(import.meta.url));

let pass = 0;
let fail = 0;
export const ok = (c: unknown, name: string, extra = '') => {
  if (c) { pass++; console.log('  ✓', name); } else { fail++; console.log('  ✗ FAIL:', name, extra); }
};
export const section = (s: string) => console.log('\n' + s);
export const done = (): never => {
  console.log(`\n${pass} passed, ${fail} failed`);
  process.exit(fail ? 1 : 0);
};
export async function waitFor(fn: () => unknown | Promise<unknown>, ms = 8000, step = 100) {
  const t = Date.now();
  while (Date.now() - t < ms) {
    try { if (await fn()) return true; } catch { /* keep waiting */ }
    await sleep(step);
  }
  return false;
}

/* ───────────── mock llama.cpp-style backend ───────────── */

export interface MockState {
  ready: boolean; model: string; health: number; busy: number; hits: number; lastBody: any; delay: number; tokens: number; tokenGapMs: number;
}
export interface Mock { st: MockState; srv: http.Server; close: () => Promise<void>; reopen: () => Promise<void>; }

export function mock(port: number, opts: Partial<MockState> = {}): Promise<Mock> {
  const st: MockState = { ready: true, model: 'mock-model', health: 200, busy: 0, hits: 0, lastBody: null, delay: 0, tokens: 12, tokenGapMs: 5, ...opts };
  const srv = http.createServer((req, res) => {
    if (req.url === '/health') { res.writeHead(st.health, { 'content-type': 'application/json' }); return res.end('{"status":"x"}'); }
    if (req.url === '/v1/models') {
      if (!st.ready) { res.writeHead(503); return res.end('{"error":"loading"}'); }
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ object: 'list', data: [{ id: st.model, object: 'model' }] }));
    }
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', async () => {
      if (st.busy > 0) { st.busy--; res.writeHead(429, { 'content-type': 'application/json' }); return res.end('{"error":"busy"}'); }
      st.hits++;
      try { st.lastBody = JSON.parse(body); } catch { st.lastBody = body; }
      if (st.delay) await sleep(st.delay);
      const stream = st.lastBody && st.lastBody.stream;
      if (req.url!.endsWith('/chat/completions')) {
        if (!stream) {
          res.writeHead(200, { 'content-type': 'application/json' });
          return res.end(JSON.stringify({ id: 'c1', object: 'chat.completion', model: st.model, choices: [{ index: 0, message: { role: 'assistant', content: 'hello from ' + st.model }, finish_reason: 'stop' }], usage: { prompt_tokens: 7, completion_tokens: 5 } }));
        }
        res.writeHead(200, { 'content-type': 'text/event-stream' });
        for (let i = 0; i < st.tokens; i++) {
          if (res.destroyed) return;
          res.write(`data: ${JSON.stringify({ id: 'c1', object: 'chat.completion.chunk', model: st.model, choices: [{ index: 0, delta: { content: 'w' + i + ' ' } }] })}\n\n`);
          await sleep(st.tokenGapMs);
        }
        res.write(`data: ${JSON.stringify({ id: 'c1', model: st.model, choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
        if (st.lastBody.stream_options?.include_usage) {
          res.write(`data: ${JSON.stringify({ id: 'c1', model: st.model, choices: [], usage: { prompt_tokens: 21, completion_tokens: st.tokens }, timings: { predicted_per_second: 99.5, prompt_per_second: 1234 } })}\n\n`);
        }
        res.write('data: [DONE]\n\n');
        return res.end();
      }
      if (req.url!.endsWith('/messages')) {
        res.writeHead(200, { 'content-type': 'application/json' });
        return res.end(JSON.stringify({ id: 'm1', type: 'message', model: st.model, content: [{ type: 'text', text: 'hi' }], usage: { input_tokens: 3, output_tokens: 2 } }));
      }
      res.writeHead(404); res.end('{}');
    });
  });
  return new Promise((resolve) => srv.listen(port, '127.0.0.1', () => resolve({
    st, srv,
    close: () => new Promise<void>((x) => { srv.closeAllConnections?.(); srv.close(() => x()); }),
    reopen: () => new Promise<void>((x) => srv.listen(port, '127.0.0.1', () => x())),
  })));
}

/* ───────────── processes ───────────── */

const exe = process.platform === 'win32' ? '.exe' : '';
function targetDir() {
  return process.env.CARGO_TARGET_DIR ?? path.join(here, '..', 'target');
}
export const ROUTER_BIN = process.env.ROUTER_BIN ?? path.join(targetDir(), 'debug', 'smallmouth-router' + exe);
export const DASH_BIN = process.env.DASH_BIN ?? path.join(targetDir(), 'debug', 'smallmouth-dashboard' + exe);
export const TOKEN = 'test-control-token';

export interface Proc { child: ChildProcess; exited: Promise<number | null>; log: string[]; stop: (sig?: NodeJS.Signals) => Promise<void>; }
export function run(bin: string, env: Record<string, string>, label: string): Proc {
  const child = spawn(bin, [], { env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
  const log: string[] = [];
  const add = (d: Buffer) => { for (const l of d.toString().split('\n')) if (l.trim()) log.push(l); if (log.length > 400) log.splice(0, 200); };
  child.stdout!.on('data', add);
  child.stderr!.on('data', add);
  const exited = new Promise<number | null>((r) => child.on('exit', (c) => r(c)));
  return {
    child, exited, log,
    stop: async (sig: NodeJS.Signals = 'SIGTERM') => {
      if (child.exitCode !== null) return;
      child.kill(sig);
      const t = setTimeout(() => child.kill('SIGKILL'), 8000);
      await exited;
      clearTimeout(t);
    },
  };
}

export interface Node { dir: string; api: string; ctl: string; proc: Proc; env: Record<string, string>; }
export async function startRouter(o: { api: number; ctl: number; dir?: string; env?: Record<string, string> }): Promise<Node> {
  const dir = o.dir ?? fs.mkdtempSync(path.join(os.tmpdir(), 'smallmouth-test-'));
  const env = { DATA_DIR: dir, API_PORT: String(o.api), CONTROL_PORT: String(o.ctl), API_HOST: '127.0.0.1', CONTROL_HOST: '127.0.0.1', CONTROL_TOKEN: TOKEN, ...o.env };
  const proc = run(ROUTER_BIN, env, 'router');
  const api = `http://127.0.0.1:${o.api}`;
  const up = await waitFor(async () => (await fetch(api + '/health')).ok, 15000, 50);
  if (!up) { console.error(proc.log.join('\n')); throw new Error('router did not start'); }
  return { dir, api, ctl: `http://127.0.0.1:${o.ctl}`, proc, env };
}

export async function startDashboard(o: { port: number; ctl: number; web?: string }): Promise<{ url: string; web: string; proc: Proc }> {
  const web = o.web ?? fs.mkdtempSync(path.join(os.tmpdir(), 'smallmouth-web-'));
  if (!fs.existsSync(path.join(web, 'index.html'))) fs.writeFileSync(path.join(web, 'index.html'), '<!doctype html><title>test ui</title>');
  const proc = run(DASH_BIN, { DASH_PORT: String(o.port), DASH_HOST: '127.0.0.1', ROUTER_CONTROL: `http://127.0.0.1:${o.ctl}`, CONTROL_TOKEN: TOKEN, WEB_DIR: web }, 'dashboard');
  const url = `http://127.0.0.1:${o.port}`;
  if (!(await waitFor(async () => (await fetch(url + '/')).ok, 8000, 50))) throw new Error('dashboard did not start');
  return { url, web, proc };
}

export function firstRun(dir: string) {
  const t = fs.readFileSync(path.join(dir, 'first-run.txt'), 'utf8');
  return { adminPw: /admin password: (\S+)/.exec(t)![1], ownerKey: /owner API key:\s+(\S+)/.exec(t)![1], syncToken: /HA sync token:\s+(\S+)/.exec(t)![1] };
}

/** Direct access to a router's control API (what the dashboard does on the user's behalf). */
export function control(base: string) {
  return async (method: string, p: string, body?: unknown, token = TOKEN): Promise<any> => {
    const r = await fetch(base + p, { method, headers: { 'content-type': 'application/json', authorization: 'Bearer ' + token }, body: body === undefined ? undefined : JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw Object.assign(new Error(`${method} ${p} -> ${r.status} ${JSON.stringify(j)}`), { status: r.status });
    return j;
  };
}

/** Admin calls the way the browser makes them: through the dashboard with a session cookie. */
export function dashClient(url: string) {
  let cookie = '';
  return async (method: string, p: string, body?: unknown): Promise<any> => {
    const r = await fetch(url + p, { method, headers: { 'content-type': 'application/json', cookie }, body: body === undefined ? undefined : JSON.stringify(body) });
    const sc = r.headers.get('set-cookie');
    if (sc) cookie = sc.split(';')[0];
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw Object.assign(new Error(`${p} -> ${r.status} ${JSON.stringify(j)}`), { status: r.status });
    return j;
  };
}

export const chat = (api: string, key: string, body: unknown, p = '/v1/chat/completions') =>
  fetch(api + p, { method: 'POST', headers: { 'content-type': 'application/json', authorization: 'Bearer ' + key }, body: JSON.stringify(body) });

export async function sse(r: Response) {
  const t = await r.text();
  return t.split('\n').filter((l) => l.startsWith('data:')).map((l) => l.slice(5).trim());
}

export function cleanup(...dirs: string[]) {
  for (const d of dirs) try { fs.rmSync(d, { recursive: true, force: true }); } catch { /* ignore */ }
}
