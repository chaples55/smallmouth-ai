// High availability: replica mirrors the primary, is read-only, and can be promoted.
import { startRouter, firstRun, control, mock, chat, ok, section, done, waitFor, cleanup, TOKEN, type Mock, type Node } from './lib.ts';

const primary = await startRouter({ api: 18400, ctl: 18402 });
let replica: Node | undefined;
let m: Mock | undefined;

try {
  const { ownerKey, syncToken } = firstRun(primary.dir);
  const P = control(primary.ctl);
  m = await mock(19401, { model: 'ha-model' });
  await P('POST', '/api/backends', { name: 'Only', url: '127.0.0.1:19401' });
  await P('POST', '/api/users', { name: 'bob' });

  section('replica seeds itself from the primary');
  replica = await startRouter({
    api: 18410, ctl: 18412,
    env: { HA_ROLE: 'replica', HA_PEER: primary.ctl, HA_TOKEN: syncToken },
  });
  const R = control(replica.ctl);
  ok(await waitFor(async () => (await R('GET', '/api/users')).some((u: any) => u.name === 'bob'), 12000, 250), 'users replicated');
  ok((await R('GET', '/api/state')).backends.some((b: any) => b.name === 'Only'), 'servers replicated');
  ok((await R('GET', '/api/ha')).role === 'replica', 'replica reports its role');
  ok(await waitFor(async () => (await R('GET', '/api/ha')).syncOk === true, 8000), 'peer sync reported OK');

  section('the owner key works on both nodes (VIP can move at any time)');
  ok(await waitFor(async () => (await chat(replica!.api, ownerKey, { messages: [] })).status === 200, 12000, 250), 'same key answers on the replica');
  ok(await waitFor(async () => (await R('GET', '/api/state')).online === 1, 12000, 100), 'replica probes the mirrored server and sees it ready');
  const j: any = await (await chat(replica.api, ownerKey, { messages: [] })).json();
  ok(j.choices[0].message.content === 'hello from ha-model', 'replica routes to the same backend');

  section('replica is read-only');
  try { await R('POST', '/api/users', { name: 'Nope' }); ok(false, 'replica rejects edits'); } catch (e: any) { ok(e.status === 409, 'replica rejects edits (409)'); }
  try { await R('PUT', '/api/config', { noServerMessage: 'x' }); ok(false, 'replica rejects config edits'); } catch (e: any) { ok(e.status === 409, 'replica rejects config edits (409)'); }

  section('changes on the primary reach the replica');
  await P('POST', '/api/users', { name: 'charlie' });
  await P('PUT', '/api/config', { noServerMessage: 'synced message' });
  ok(await waitFor(async () => (await R('GET', '/api/users')).some((u: any) => u.name === 'charlie'), 12000, 250), 'new user replicated');
  ok(await waitFor(async () => (await R('GET', '/api/config')).noServerMessage === 'synced message', 12000, 250), 'settings replicated');

  section('sync endpoint is protected');
  ok((await fetch(primary.ctl + '/ha/export')).status === 401, '/ha/export without token → 401');
  ok((await fetch(primary.ctl + '/ha/export', { headers: { authorization: 'Bearer ' + TOKEN } })).status === 401, 'control token is not the sync token');

  section('primary disappears → promote');
  await primary.proc.stop();
  ok(await waitFor(async () => (await R('GET', '/api/ha')).syncOk === false, 12000, 250), 'replica notices the primary is gone');
  ok((await chat(replica.api, ownerKey, { messages: [] })).status === 200, 'replica keeps serving with its mirrored config');
  await R('POST', '/api/ha/promote');
  ok((await R('GET', '/api/ha')).role === 'primary', 'promoted to primary');
  const made = await R('POST', '/api/users', { name: 'After' });
  ok(!!made.key, 'edits allowed after promotion');
} finally {
  await primary.proc.stop().catch(() => {});
  if (replica) await replica.proc.stop().catch(() => {});
  if (m) await m.close().catch(() => {});
  cleanup(primary.dir, ...(replica ? [replica.dir] : []));
}
done();
