import { For, Show, createSignal } from 'solid-js';
import type { BackendInput } from '../generated/BackendInput';
import type { BackendStateView } from '../generated/BackendStateView';
import { closeModal, ctrl, guard, isReplica, openModal, refresh, state, stateTxt, toast } from '../lib';

const patch = guard(async (id: string, body: BackendInput) => { await ctrl.editBackend(id, body); await refresh(); });

const move = guard(async (id: string, d: number) => {
  const ids = state()!.backends.map((b) => b.id);
  const i = ids.indexOf(id), j = i + d;
  if (j < 0 || j >= ids.length) return;
  [ids[i], ids[j]] = [ids[j], ids[i]];
  await ctrl.orderBackends({ ids });
  await refresh();
});

const remove = guard(async (b: BackendStateView) => {
  if (!confirm(`Remove ${b.name} (${b.url})?`)) return;
  await ctrl.delBackend(b.id);
  await refresh();
});

const probeNow = guard(async (b: BackendStateView) => {
  const res = await ctrl.probeBackend(b.id);
  await refresh();
  toast(`${b.name}: ${res.ready ? 'ready' : res.reason || res.status}`);
});

function Editor(props: { b?: BackendStateView }) {
  const b = props.b;
  const [name, setName] = createSignal(b?.name ?? '');
  const [url, setUrl] = createSignal(b?.url ?? '');
  const [key, setKey] = createSignal('');
  const [clear, setClear] = createSignal(false);
  const [extra, setExtra] = createSignal(b && Object.keys(b.extraBody).length ? JSON.stringify(b.extraBody) : '');
  const [hp, setHp] = createSignal(b?.healthPath ?? '');
  const [deep, setDeep] = createSignal(b?.deepProbe ?? false);
  const save = guard(async () => {
    const body: BackendInput = { name: name(), url: url(), extraBody: extra(), healthPath: hp(), deepProbe: deep() };
    if (key()) body.apiKey = key();
    if (clear()) body.apiKey = '';
    if (b) await ctrl.editBackend(b.id, body);
    else await ctrl.addBackend(body);
    closeModal();
    await refresh();
    toast('Saved');
  });
  return (
    <>
      <h3>{b ? 'Edit' : 'Add'} server</h3>
      <label>Name</label><input value={name()} onInput={(e) => setName(e.currentTarget.value)} placeholder="gpu-primary" />
      <label>Address — IP:port or full URL (no /v1 needed)</label><input value={url()} onInput={(e) => setUrl(e.currentTarget.value)} placeholder="10.0.0.10:8080" />
      <label>API key sent to this server {b?.hasKey ? '(a key is saved — leave blank to keep, type to replace)' : '(optional)'}</label>
      <input type="password" autocomplete="off" value={key()} onInput={(e) => setKey(e.currentTarget.value)} />
      <Show when={b?.hasKey}><label><input type="checkbox" checked={clear()} onChange={(e) => setClear(e.currentTarget.checked)} /> clear saved key</label></Show>
      <label>Extra request-body JSON merged into every request to this server (optional)</label>
      <textarea rows={3} class="mono" placeholder='{"suffix_draft": 0}' value={extra()} onInput={(e) => setExtra(e.currentTarget.value)} />
      <label>Health path (default /health)</label><input value={hp()} onInput={(e) => setHp(e.currentTarget.value)} placeholder="/health" />
      <label><input type="checkbox" checked={deep()} onChange={(e) => setDeep(e.currentTarget.checked)} /> Deep readiness probe — periodically run a 1-token completion (only while idle)</label>
      <div class="row" style={{ 'margin-top': '16px' }}><button class="btn pri" onClick={save}>Save</button><button class="btn" onClick={closeModal}>Cancel</button></div>
    </>
  );
}

export default function Servers() {
  const bs = () => state()!.backends;
  return (
    <div class="panel">
      <Show when={isReplica()}><div class="warnbar">This node is a read-only replica — make changes on the primary.</div></Show>
      <h2>Servers — top of list = highest priority <button class="btn sm pri" disabled={isReplica()} onClick={() => openModal(() => <Editor />)}>+ Add server</button></h2>
      <p class="mut" style={{ 'margin-top': '0' }}>The router sends each request to the first server in this list that is <b>ready</b> (health OK and a model loaded). Model names are ignored — whatever a server reports is what gets used.</p>
      <div class="scroll">
        <table>
          <thead><tr><th>#</th><th>Order</th><th>Name</th><th>URL</th><th>Status</th><th>Serving</th><th>On</th><th></th></tr></thead>
          <tbody>
            <For each={bs()}>
              {(b, i) => (
                <tr>
                  <td>{i() + 1}</td>
                  <td>
                    <button class="btn sm" disabled={!i() || isReplica()} onClick={() => move(b.id, -1)}>▲</button>{' '}
                    <button class="btn sm" disabled={i() >= bs().length - 1 || isReplica()} onClick={() => move(b.id, 1)}>▼</button>
                  </td>
                  <td>{b.name}</td>
                  <td class="mono">{b.url}</td>
                  <td class={b.ready ? 'ok' : b.status === 'loading' ? 'warn' : 'bad'}>{stateTxt(b)}{b.reason && !b.ready && b.enabled ? ' — ' + b.reason : ''}</td>
                  <td class="mono">{b.served ?? '–'}</td>
                  <td><input type="checkbox" checked={b.enabled} disabled={isReplica()} onChange={(e) => patch(b.id, { enabled: e.currentTarget.checked })} /></td>
                  <td>
                    <button class="btn sm" disabled={isReplica()} onClick={() => probeNow(b)}>Probe</button>{' '}
                    <button class="btn sm" disabled={isReplica()} onClick={() => openModal(() => <Editor b={b} />)}>Edit</button>{' '}
                    <button class="btn sm dng" disabled={isReplica()} onClick={() => remove(b)}>Remove</button>
                  </td>
                </tr>
              )}
            </For>
          </tbody>
        </table>
      </div>
    </div>
  );
}
