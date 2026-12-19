import { For, Show, createResource, createSignal } from 'solid-js';
import type { UsageView } from '../generated/UsageView';
import type { UserCreated } from '../generated/UserCreated';
import type { UserView } from '../generated/UserView';
import { api, closeModal, fmt, guard, isReplica, openModal, refresh, state, tick, toast } from '../lib';

function KeyShown(props: { title: string; keyText: string }) {
  return (
    <>
      <h3>{props.title}</h3>
      <p class="mut">Copy this key now — it is only shown once.</p>
      <div class="key mono">{props.keyText}</div>
      <div class="row" style={{ 'margin-top': '14px' }}>
        <button class="btn pri" onClick={() => navigator.clipboard.writeText(props.keyText).then(() => toast('Copied'))}>Copy</button>
        <button class="btn" onClick={closeModal}>Done</button>
      </div>
    </>
  );
}

function AddUser() {
  const [name, setName] = createSignal('');
  const create = guard(async () => {
    const r = await api<UserCreated>('POST', '/api/users', { name: name(), priority: null });
    await refresh();
    openModal(() => <KeyShown title={'Key for ' + r.user.name} keyText={r.key} />);
  });
  return (
    <>
      <h3>Add user</h3>
      <label>Name</label>
      <input placeholder="alice" value={name()} onInput={(e) => setName(e.currentTarget.value)} onKeyDown={(e) => e.key === 'Enter' && create()} autofocus />
      <div class="row" style={{ 'margin-top': '16px' }}><button class="btn pri" onClick={create}>Create</button><button class="btn" onClick={closeModal}>Cancel</button></div>
    </>
  );
}

function Priority(props: { u: UserView }) {
  const all = state()!.backends;
  const start = props.u.priority ? props.u.priority.map((id) => all.find((b) => b.id === id)).filter((b): b is NonNullable<typeof b> => !!b) : all.slice();
  const [order, setOrder] = createSignal(start);
  const [inc, setInc] = createSignal(new Set(props.u.priority ?? all.map((b) => b.id)));
  const [custom, setCustom] = createSignal(!!props.u.priority);
  const swap = (i: number, d: number) => setOrder((o) => { const n = o.slice(); [n[i], n[i + d]] = [n[i + d], n[i]]; return n; });
  const toggle = (id: string, on: boolean) => setInc((s) => { const n = new Set(s); if (on) n.add(id); else n.delete(id); return n; });
  const save = guard(async () => {
    await api('PUT', '/api/users/' + props.u.id, { priority: custom() ? order().filter((b) => inc().has(b.id)).map((b) => b.id) : null });
    closeModal();
    toast('Saved');
    await refresh();
  });
  return (
    <>
      <h3>Priority for {props.u.name}</h3>
      <label>
        <input type="checkbox" checked={custom()} onChange={(e) => {
          setCustom(e.currentTarget.checked);
          if (!e.currentTarget.checked) { setOrder(all.slice()); setInc(new Set(all.map((b) => b.id))); }
        }} /> Use a custom order for this user (otherwise the global order applies)
      </label>
      <p class="mut">Unchecked servers are never used for this user.</p>
      <ul class="prio">
        <For each={order()}>
          {(b, i) => (
            <li>
              <input type="checkbox" checked={inc().has(b.id)} disabled={!custom()} onChange={(e) => toggle(b.id, e.currentTarget.checked)} />
              <span style={{ flex: 1 }}>{i() + 1}. {b.name} <span class="mut mono">{b.url}</span></span>
              <button class="btn sm" disabled={!custom() || i() === 0} onClick={() => swap(i(), -1)}>▲</button>
              <button class="btn sm" disabled={!custom() || i() >= order().length - 1} onClick={() => swap(i(), 1)}>▼</button>
            </li>
          )}
        </For>
      </ul>
      <div class="row"><button class="btn pri" onClick={save}>Save</button><button class="btn" onClick={closeModal}>Cancel</button></div>
    </>
  );
}

export default function Users() {
  const [users] = createResource(tick, () => api<UserView[]>('GET', '/api/users'));
  const [usage] = createResource(tick, () => api<UsageView>('GET', '/api/usage?days=0'));
  const rows = () => users.latest ?? [];
  const byId = () => Object.fromEntries((usage.latest?.users ?? []).map((u) => [u.id, u]));
  const ro = isReplica;

  const enable = guard(async (u: UserView, on: boolean) => { await api('PUT', '/api/users/' + u.id, { enabled: on }); await refresh(); });
  const rename = guard(async (u: UserView) => {
    const n = prompt('New name', u.name);
    if (!n) return;
    await api('PUT', '/api/users/' + u.id, { name: n });
    await refresh();
  });
  const regen = guard(async (u: UserView) => {
    if (!confirm(`Generate a new key for ${u.name}? The old key stops working immediately.`)) return;
    const r = await api<UserCreated>('POST', '/api/users/' + u.id + '/regenerate');
    openModal(() => <KeyShown title={'New key for ' + u.name} keyText={r.key} />);
  });
  const del = guard(async (u: UserView) => {
    if (!confirm(`Delete user ${u.name}? Their key stops working.`)) return;
    await api('DELETE', '/api/users/' + u.id);
    await refresh();
  });

  return (
    <div class="panel">
      <Show when={ro()}><div class="warnbar">This node is a read-only replica — make changes on the primary.</div></Show>
      <h2>Users &amp; API keys <button class="btn sm pri" disabled={ro()} onClick={() => openModal(() => <AddUser />)}>+ Add user</button></h2>
      <p class="mut" style={{ 'margin-top': '0' }}>Everyone uses the same base URL with their own key: <code>https://&lt;your-public-host&gt;/v1</code> · model name <code>{state()!.publicModelName}</code></p>
      <div class="scroll">
        <table>
          <thead><tr><th>Name</th><th>Key</th><th>Enabled</th><th>Priority</th><th>Current target</th><th class="num">Requests</th><th class="num">Out tok</th><th></th></tr></thead>
          <tbody>
            <For each={rows()}>
              {(u) => {
                const target = () => {
                  const su = state()!.users.find((x) => x.id === u.id);
                  return state()!.backends.find((b) => b.id === su?.primary);
                };
                return (
                  <tr>
                    <td>{u.name}</td>
                    <td class="mono mut">{u.keyHint}</td>
                    <td><input type="checkbox" checked={u.enabled} disabled={ro()} onChange={(e) => enable(u, e.currentTarget.checked)} /></td>
                    <td>{u.priority ? <span class="warn">custom</span> : <span class="mut">global</span>}</td>
                    <td>{target() ? target()!.name : <span class="bad">none</span>}</td>
                    <td class="num">{fmt(byId()[u.id]?.req ?? 0)}</td>
                    <td class="num">{fmt(byId()[u.id]?.ct ?? 0)}</td>
                    <td>
                      <button class="btn sm" disabled={ro()} onClick={() => openModal(() => <Priority u={u} />)}>Priority</button>{' '}
                      <button class="btn sm" disabled={ro()} onClick={() => regen(u)}>New key</button>{' '}
                      <button class="btn sm" disabled={ro()} onClick={() => rename(u)}>Rename</button>{' '}
                      <button class="btn sm dng" disabled={ro()} onClick={() => del(u)}>Delete</button>
                    </td>
                  </tr>
                );
              }}
            </For>
          </tbody>
        </table>
      </div>
    </div>
  );
}
