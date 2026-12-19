// End-to-end: mock inference servers + the real router and dashboard binaries.
import { mock, startRouter, startDashboard, firstRun, dashClient, chat, sse, ok, section, done, waitFor, sleep, cleanup, TOKEN, type Mock, type Node, type Proc } from './lib.ts';

const A_PORT = 19001, B_PORT = 19002, C_PORT = 19003;
const node = await startRouter({ api: 18000, ctl: 18002 });
const dash = await startDashboard({ port: 18001, ctl: 18002 });
const API = node.api;
const adm = dashClient(dash.url);
const { adminPw, ownerKey } = firstRun(node.dir);

let A: Mock | undefined;
let B: Mock | undefined;
let C: Mock | undefined;
let node2: Node | undefined;
const procs: Proc[] = [node.proc, dash.proc];

try {
  section('dashboard: separate service, own login & asset handling');
  ok((await fetch(dash.url + '/api/state')).status === 401, 'admin API requires login');
  ok((await fetch(dash.url + '/')).status === 200, 'dashboard serves the UI without login (login happens in the page)');
  ok((await fetch(dash.url + '/some/spa/route')).status === 200, 'unknown paths fall back to index.html (SPA)');
  const missingAsset = await fetch(dash.url + '/assets/does-not-exist.js');
  ok(missingAsset.status === 404 && (missingAsset.headers.get('cache-control') ?? '').includes('no-store'), 'missing /assets/* returns 404 no-store (never caches index.html immutable)');
  const trav = await fetch(dash.url + '/..%2f..%2fCargo.toml');
  const travText = await trav.text();
  ok(trav.status !== 200 || (!travText.includes('[workspace]') && travText.includes('test ui')), 'path traversal attempt cannot read repo files');
  try { await adm('POST', '/api/login', { password: 'wrong' }); ok(false, 'bad password rejected'); } catch (e: any) { ok(e.status === 401, 'bad password rejected'); }
  await adm('POST', '/api/login', { password: adminPw });
  ok((await adm('GET', '/api/session')).ok === true, 'admin login');
  ok((await fetch(dash.url + '/api/auth/verify', { method: 'POST' })).status === 401, 'internal verify endpoint is not reachable through the dashboard');
  ok((await fetch(dash.url + '/api/auth/epoch')).status === 401, 'internal epoch endpoint is not reachable through the dashboard');
  ok((await fetch(`http://127.0.0.1:18002/api/state`)).status === 401, 'control API rejects calls without the control token');

  // Verify logout immediately revokes the session cookie (even if replayed)
  const tmpLogin = await fetch(dash.url + '/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: adminPw }) });
  const replayCookie = tmpLogin.headers.get('set-cookie')!.split(';')[0];
  ok((await fetch(dash.url + '/api/session', { headers: { cookie: replayCookie } })).status === 200, 'fresh session cookie works');
  await fetch(dash.url + '/api/logout', { method: 'POST', headers: { cookie: replayCookie } });
  ok((await fetch(dash.url + '/api/session', { headers: { cookie: replayCookie } })).status === 401, 'logged-out session cookie is revoked server-side');

  let st = await adm('GET', '/api/state');
  ok(st.backends.length === 0, 'fresh install starts with no pre-seeded backends');
  const rawNodeText = await (await fetch(`${node.ctl}/api/node`, { headers: { authorization: 'Bearer ' + TOKEN } })).text();
  ok(/"pid":\d+[,}]/.test(rawNodeText), 'control API serializes integer fields as clean JSON integers (no .0)', rawNodeText);
  await adm('PUT', '/api/config', { probe: { intervalMs: 400, timeoutMs: 1500 } });

  section('API auth');
  ok((await fetch(API + '/v1/models')).status === 401, 'API without key → 401');
  ok((await fetch(API + '/v1/models', { headers: { authorization: 'Bearer nope' } })).status === 401, 'API with wrong key → 401');
  const models = await (await fetch(API + '/v1/models', { headers: { authorization: 'Bearer ' + ownerKey } })).json();
  ok(models.data[0].id === 'smaLLMouth' && models.data[0].context_length === 262144, '/v1/models advertises smaLLMouth + context length');
  ok((await (await fetch(API + '/health')).json()).status === 'ok', '/health answers without a key');

  section('no servers → in-chat fallback message');
  ok((await fetch(API + '/v1/chat/completions', { headers: { authorization: 'Bearer ' + ownerKey } })).status === 503, 'GET /v1/chat/completions does not return a 200 fake reply');
  let r = await chat(API, ownerKey, { model: 'anything', messages: [{ role: 'user', content: 'hi' }] });
  let j: any = await r.json();
  ok(r.status === 200 && j.choices[0].message.content.startsWith('No server is up right now'), 'non-stream chat gets fallback message', JSON.stringify(j));
  ok(j.model === 'smaLLMouth', 'fallback carries public model name');
  let ev = await sse(await chat(API, ownerKey, { stream: true, stream_options: { include_usage: true }, messages: [] }));
  const text = ev.filter((e) => e !== '[DONE]').map((e) => JSON.parse(e)).map((c) => c.choices?.[0]?.delta?.content || '').join('');
  ok(text.startsWith('No server is up right now') && ev.at(-1) === '[DONE]', 'streamed chat gets fallback message + [DONE]');
  j = await (await chat(API, ownerKey, { messages: [] }, '/v1/messages')).json();
  ok(j.type === 'message' && j.content[0].text.startsWith('No server'), 'anthropic /v1/messages fallback');
  const rs: any = await (await chat(API, ownerKey, { input: 'x' }, '/v1/responses')).json();
  ok(rs.object === 'response' && rs.output[0].content[0].text.startsWith('No server'), 'responses API fallback');
  const sres = await (await chat(API, ownerKey, { input: 'x', stream: true }, '/v1/responses')).text();
  ok(sres.includes('response.output_text.delta') && sres.includes('response.completed'), 'streamed responses API fallback');
  r = await chat(API, ownerKey, { input: 'x' }, '/v1/embeddings');
  ok(r.status === 503, 'embeddings → 503 JSON error');
  await adm('PUT', '/api/config', { noServerMessage: 'Custom down message' });
  j = await (await chat(API, ownerKey, { messages: [] })).json();
  ok(j.choices[0].message.content === 'Custom down message', 'fallback message is editable');
  st = await adm('GET', '/api/state');
  ok(st.todayRequests >= 7, 'StateView.todayRequests counts fallback replies when no servers exist', String(st.todayRequests));

  section('routing + failover + Unicode backend name');
  A = await mock(A_PORT, { model: 'primary-model' });
  B = await mock(B_PORT, { model: 'fallback-model' });
  const ba = await adm('POST', '/api/backends', { name: 'GPU — primary', url: `127.0.0.1:${A_PORT}` });
  const bb = await adm('POST', '/api/backends', { name: 'B', url: `http://127.0.0.1:${B_PORT}/v1` });
  ok(await waitFor(async () => (await adm('GET', '/api/state')).online === 2), 'both servers detected ready');
  st = await adm('GET', '/api/state');
  ok(st.primary === ba.id, 'primary = first in priority order');
  ok(st.backends[0].served === 'primary-model', 'served model discovered from /v1/models');
  r = await chat(API, ownerKey, { model: 'smaLLMouth', reasoning_effort: 'low', reasoning: { effort: 'low' }, chat_template_kwargs: { enable_thinking: false, foo: 1 }, messages: [{ role: 'user', content: 'x' }] });
  j = await r.json();
  ok(r.status === 200 && j.model === 'smaLLMouth' && j.choices[0].message.content === 'hello from primary-model', 'non-stream proxied with non-ASCII backend name, model rewritten to smaLLMouth', JSON.stringify(j));
  ok(A.st.lastBody.model === 'primary-model', 'request model rewritten to what backend serves', A.st.lastBody.model);
  ok(A.st.lastBody.reasoning_effort === undefined && A.st.lastBody.reasoning === undefined && A.st.lastBody.chat_template_kwargs.enable_thinking === undefined && A.st.lastBody.chat_template_kwargs.foo === 1, 'client reasoning overrides stripped (server default = max)');
  await adm('PUT', '/api/config', { reasoning: { mode: 'force', value: 'high' } });
  await (await chat(API, ownerKey, { reasoning_effort: 'low', chat_template_kwargs: { enable_thinking: false, bar: 2 }, messages: [] })).json();
  ok(A.st.lastBody.reasoning_effort === 'high' && A.st.lastBody.chat_template_kwargs?.enable_thinking === undefined && A.st.lastBody.chat_template_kwargs?.bar === 2, 'Force reasoning mode sets effort and strips chat_template_kwargs overrides');
  await adm('PUT', '/api/config', { reasoning: { mode: 'server-default' } });

  r = await chat(API, ownerKey, { stream: true, messages: [{ role: 'user', content: 'x' }] });
  ev = await sse(r);
  ok(ev.length === 12 + 1 + 1 && ev.at(-1) === '[DONE]', 'stream proxied; injected usage chunk hidden from client', 'got ' + ev.length);
  ok(ev.every((e) => e === '[DONE]' || JSON.parse(e).model === 'smaLLMouth'), 'every SSE chunk carries smaLLMouth');
  ok(A.st.lastBody.stream_options?.include_usage, 'router requested usage from backend');
  r = await chat(API, ownerKey, { stream: true, stream_options: { include_usage: true }, messages: [] });
  ev = await sse(r);
  ok(ev.some((e) => e !== '[DONE]' && JSON.parse(e).usage), 'client-requested usage chunk is passed through');
  j = await (await chat(API, ownerKey, { messages: [] }, '/v1/messages')).json();
  ok(j.type === 'message' && j.model === 'smaLLMouth', 'anthropic messages proxied, model rewritten');

  await A.close(); // Primary dies
  const t0 = Date.now();
  j = await (await chat(API, ownerKey, { messages: [{ role: 'user', content: 'x' }] })).json();
  const failoverMs = Date.now() - t0;
  ok(j.choices[0].message.content === 'hello from fallback-model', 'primary down → request transparently served by fallback', JSON.stringify(j).slice(0, 120));
  // Windows loopback TCP SYN retry adds ~2 s on closed ports; Linux returns immediate RST (< 1.5 s)
  const maxFailoverMs = process.platform === 'win32' ? 3500 : 1500;
  ok(failoverMs < maxFailoverMs, `failover latency < ${maxFailoverMs} ms (${failoverMs} ms)`);
  ok(await waitFor(async () => (await adm('GET', '/api/state')).primary === bb.id), 'dashboard primary switches to B');
  await A.reopen();
  ok(await waitFor(async () => (await adm('GET', '/api/state')).primary === ba.id, 6000), 'A returns → primary switches back automatically');

  section('readiness (not just up)');
  A.st.ready = false; A.st.health = 503;
  ok(await waitFor(async () => (await adm('GET', '/api/state')).primary === bb.id, 6000), 'server answering 503 (loading) is NOT routed to');
  A.st.ready = true; A.st.health = 200;
  ok(await waitFor(async () => (await adm('GET', '/api/state')).primary === ba.id, 6000), 'ready again once loaded');

  section('concurrency: wait on primary');
  A.st.busy = 3;
  j = await (await chat(API, ownerKey, { messages: [] })).json();
  ok(j.choices[0].message.content.includes('primary-model') && A.st.hits > 0, 'busy (429) primary is waited on, not skipped', JSON.stringify(j).slice(0, 100));
  const hitsB = B.st.hits;
  A.st.delay = 600;
  const [p1, p2] = await Promise.all([chat(API, ownerKey, { messages: [] }), chat(API, ownerKey, { messages: [] })]);
  await Promise.all([p1.json(), p2.json()]);
  A.st.delay = 0;
  ok(B.st.hits === hitsB, 'concurrent requests all stay on the primary');

  section('per-user priority override + allowlist preservation + extraBody');
  const fam = await adm('POST', '/api/users', { name: 'alice', priority: [bb.id] });
  C = await mock(C_PORT, { model: 'third-model' });
  const bc = await adm('POST', '/api/backends', { name: 'C', url: `127.0.0.1:${C_PORT}` });
  const aliceAfterAdd = (await adm('GET', '/api/users')).find((u: any) => u.id === fam.user.id);
  ok(aliceAfterAdd.priority.length === 1 && aliceAfterAdd.priority[0] === bb.id, 'adding a new server preserves custom user priority allowlists');
  await adm('DELETE', '/api/backends/' + bc.id);
  await C.close();
  C = undefined;

  j = await (await chat(API, fam.key, { messages: [] })).json();
  ok(j.choices[0].message.content.includes('fallback-model'), 'per-user override routes alice to B first');
  await adm('PUT', '/api/backends/' + bb.id, { extraBody: { suffix_draft: 0 } });
  await chat(API, fam.key, { messages: [] });
  ok(B.st.lastBody.suffix_draft === 0, 'per-server extraBody merged into request');
  await adm('PUT', '/api/users/' + fam.user.id, { enabled: false });
  ok((await chat(API, fam.key, { messages: [] })).status === 403, 'disabled user rejected');
  const rg = await adm('POST', '/api/users/' + fam.user.id + '/regenerate');
  await adm('PUT', '/api/users/' + fam.user.id, { enabled: true });
  ok((await chat(API, fam.key, { messages: [] })).status === 401 && (await chat(API, rg.key, { messages: [] })).status === 200, 'regenerated key replaces the old one');
  await adm('PUT', '/api/users/' + fam.user.id, { priority: null });
  ok((await adm('GET', '/api/users')).find((u: any) => u.id === fam.user.id).priority === null, 'priority override can be cleared');

  section('priority change + stats');
  await adm('PUT', '/api/backends/order', { ids: [bb.id, ba.id] });
  j = await (await chat(API, ownerKey, { messages: [] })).json();
  ok(j.choices[0].message.content.includes('fallback-model'), 'reordering priority takes effect immediately');
  const us = await adm('GET', '/api/usage?days=1');
  const reqs = await adm('GET', '/api/requests?limit=50');
  ok(us.backends.length >= 2 && us.users.some((u: any) => u.name === 'alice') && reqs.length > 5, 'per-server / per-user usage + recent requests recorded');
  ok(reqs.some((x: any) => x.tps === 99.5), 'decode speed taken from backend timings');
  ok(reqs.some((x: any) => x.fake), 'fallback replies are logged');
  const cfg = await adm('GET', '/api/config');
  ok(cfg.contextWindow === 262144 && cfg.reasoning.mode === 'server-default', 'config readable');
  await adm('PUT', '/api/config', { contextWindow: 131072 });
  const m2 = await (await fetch(API + '/v1/models', { headers: { authorization: 'Bearer ' + ownerKey } })).json();
  ok(m2.data[0].context_length === 131072, 'context window is configurable');

  section('password change invalidates existing dashboard sessions');
  const oldSessionResp = await fetch(dash.url + '/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: adminPw }) });
  const oldCookie = oldSessionResp.headers.get('set-cookie')!.split(';')[0];
  await adm('PUT', '/api/config', { newAdminPassword: 'new-strong-password-123' });
  ok((await fetch(dash.url + '/api/session', { headers: { cookie: oldCookie } })).status === 401, 'old dashboard session invalidated after admin password change');
  await adm('POST', '/api/login', { password: 'new-strong-password-123' });
  ok((await adm('GET', '/api/session')).ok === true, 'new Argon2id admin password works');

  section('latency overhead (non-stream, tiny)');
  const N = 150;
  const direct: number[] = [], via: number[] = [];
  for (let i = 0; i < N; i++) {
    let t = process.hrtime.bigint();
    let x = await fetch(`http://127.0.0.1:${B_PORT}/v1/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{"messages":[]}' });
    await x.text();
    direct.push(Number(process.hrtime.bigint() - t) / 1e6);
    t = process.hrtime.bigint();
    x = await chat(API, ownerKey, { messages: [] });
    await x.text();
    via.push(Number(process.hrtime.bigint() - t) / 1e6);
  }
  const med = (a: number[]) => a.sort((x, y) => x - y)[a.length >> 1];
  console.log(`  direct median ${med(direct).toFixed(2)} ms · via router median ${med(via).toFixed(2)} ms · overhead ≈ ${(med(via) - med(direct)).toFixed(2)} ms`);
  ok(med(via) - med(direct) < 5, 'router overhead under 5 ms');

  section('client abort / backend dying mid-stream');
  B.st.tokens = 400;
  const pr = chat(API, ownerKey, { stream: true, messages: [] });
  await sleep(150);
  await B.close();
  await sleep(300);
  j = await (await fetch(API + '/health')).json();
  ok(j.status === 'ok', 'backend dying mid-stream does not crash router');
  await pr.then((x) => x.text()).catch(() => {});
  await sleep(200);
  const node1 = await adm('GET', '/api/state');
  ok(node1.node.inflight === 0, 'in-flight counter returns to zero after aborted stream', String(node1.node.inflight));

  section('state survives a restart');
  const before = (await adm('GET', '/api/users')).length;
  await node.proc.stop();
  node2 = await startRouter({ api: 18000, ctl: 18002, dir: node.dir });
  procs.push(node2.proc);
  const after: any[] = await (await fetch(`${node2.ctl}/api/users`, { headers: { authorization: 'Bearer ' + TOKEN } })).json();
  ok(after.length === before && after.some((u) => u.name === 'owner'), 'users/keys persist across restart');
  const usage2: any = await (await fetch(`${node2.ctl}/api/usage`, { headers: { authorization: 'Bearer ' + TOKEN } })).json();
  ok(usage2.backends.reduce((n: number, b: any) => n + b.req, 0) > 5, 'usage statistics persist across restart');
  ok((await chat(API, ownerKey, { messages: [] })).status === 200, 'same API key works after restart');
} finally {
  for (const p of procs) await p.stop().catch(() => {});
  if (A) await A.close().catch(() => {});
  if (B) await B.close().catch(() => {});
  if (C) await C.close().catch(() => {});
  cleanup(node.dir, dash.web);
}
done();
