// Local playground: router + dashboard + two mock servers with some traffic, UI served from web/dist.
// node tools/demo.ts   →  http://127.0.0.1:18101  (password printed below)
import path from 'node:path';
import { mock, startRouter, startDashboard, firstRun, dashClient, chat, sleep, here } from '../tests/lib.ts';

const node = await startRouter({ api: 18100, ctl: 18102 });
const dash = await startDashboard({ port: 18101, ctl: 18102, web: path.join(here, '..', 'web', 'dist') });
const { adminPw, ownerKey } = firstRun(node.dir);
const adm = dashClient(dash.url);
await adm('POST', '/api/login', { password: adminPw });
const A = await mock(19101, { model: 'primary-70b-q4', tokenGapMs: 8, tokens: 40 });
const B = await mock(19102, { model: 'fallback-32b-q4', tokenGapMs: 8, tokens: 40 });
await adm('POST', '/api/backends', { name: 'gpu-primary', url: '127.0.0.1:19101' });
await adm('POST', '/api/backends', { name: 'gpu-fallback', url: '127.0.0.1:19102' });
await adm('POST', '/api/users', { name: 'alice' });
await sleep(1500);
for (let i = 0; i < 12; i++) await (await chat(node.api, ownerKey, { stream: i % 2 === 0, messages: [] })).text();
console.log(`DEMO READY  dashboard http://127.0.0.1:18101  password ${adminPw}  api key ${ownerKey}`);
void A; void B;
await new Promise(() => {});
