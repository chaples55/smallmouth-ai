// Zero-downtime update on one host: a new router process joins the API port (SO_REUSEPORT), the old one drains.
// Linux only (SO_REUSEPORT). The Windows dev box skips this.
import { mock, startRouter, firstRun, control, run, chat, sse, ok, section, done, waitFor, sleep, cleanup, ROUTER_BIN, TOKEN } from './lib.ts';

if (process.platform !== 'linux') {
  console.log('hot-swap test needs Linux (SO_REUSEPORT) — skipped');
  process.exit(0);
}

const API = 18500, CTL = 18502;
const a = await startRouter({ api: API, ctl: CTL });
const { ownerKey } = firstRun(a.dir);
const C = control(a.ctl);
const B = await mock(19501, { model: 'swap-model', tokens: 160, tokenGapMs: 25 }); // a ~4 s stream
await C('POST', '/api/backends', { name: 'S', url: '127.0.0.1:19501' });
await waitFor(async () => (await C('GET', '/api/state')).online === 1);
const pidA = (await C('GET', '/api/node')).pid;
ok((await C('GET', '/api/node')).owner === true, 'old process owns control port');

section('start the new process beside the old one');
const t0 = Date.now();
const procB = run(ROUTER_BIN, { ...a.env, API_PORT: String(API) }, 'router-b');
ok(await waitFor(() => procB.log.some((l) => l.includes('API listening')), 15000, 50), 'new process joined the API port (READY)', procB.log.join(' | '));
console.log(`  new process ready ${Date.now() - t0} ms after launch`);
ok((await C('GET', '/api/node')).pid === pidA, 'old process still owns the control port while the new one warms up');

section('long stream in flight while the old process is told to stop');
const long = chat(`http://127.0.0.1:${API}`, ownerKey, { stream: true, messages: [] });
await sleep(400);
// A request that lands on either process during the changeover must always succeed.
let failures = 0, sent = 0, stop = false;
const hammer = (async () => {
  while (!stop) {
    sent++;
    try { const r = await chat(`http://127.0.0.1:${API}`, ownerKey, { messages: [] }); if (r.status !== 200) failures++; await r.text(); } catch { failures++; }
    await sleep(20);
  }
})();
a.proc.child.kill('SIGTERM');
const swapStart = Date.now();
ok(await waitFor(async () => { try { const n = await control(a.ctl)('GET', '/api/node'); return n.pid !== pidA && n.owner === true; } catch { return false; } }, 5000, 50), 'new process takes over the control port');
console.log(`  control hand-over took ${Date.now() - swapStart} ms`);
const ev = await sse(await long);
ok(ev.length >= 160 && ev.at(-1) === '[DONE]', 'in-flight stream finished completely after SIGTERM to the old process', 'got ' + ev.length + ' events');
await sleep(500);
stop = true;
await hammer;
ok(failures === 0, `no request failed during the changeover (${sent} sent)`, `${failures} failed`);
ok(await waitFor(async () => a.proc.child.exitCode !== null, 6000, 100), 'old process exited once its stream finished');

section('state carried over');
const us: any = await control(a.ctl)('GET', '/api/usage');
ok(us.users.some((u: any) => u.name === 'owner' && u.req > 5), 'usage keeps counting across the swap');
ok((await control(a.ctl)('GET', '/api/users')).length === 1, 'config unchanged');

procB.child.kill('SIGTERM');
await procB.exited;
await B.close();
cleanup(a.dir);
void TOKEN;
done();
