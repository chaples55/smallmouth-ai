import { For, Match, Show, Switch, createSignal, onCleanup, onMount } from 'solid-js';
import { authed, closeModal, ctrl, modalView, pollError, refresh, setAuthed, startPolling, state, stopPolling, toasts } from './lib';
import Login from './tabs/Login';
import Overview from './tabs/Overview';
import Requests from './tabs/Requests';
import Usage from './tabs/Usage';
import Servers from './tabs/Servers';
import Users from './tabs/Users';
import Settings from './tabs/Settings';

const TABS = [['overview', 'Overview'], ['requests', 'Requests'], ['usage', 'Usage'], ['servers', 'Servers'], ['users', 'Users'], ['settings', 'Settings']] as const;
type Tab = (typeof TABS)[number][0];

export default function App() {
  const saved = (localStorage.getItem('tab') as Tab | null) ?? 'overview';
  const [tab, setTab] = createSignal<Tab>(TABS.some((t) => t[0] === saved) ? saved : 'overview');
  const pick = (t: Tab) => { setTab(t); localStorage.setItem('tab', t); };

  onMount(async () => {
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape' && modalView()) closeModal(); };
    window.addEventListener('keydown', onKey);
    onCleanup(() => window.removeEventListener('keydown', onKey));
    try { await ctrl.session(); setAuthed(true); startPolling(); } catch { setAuthed(false); }
  });
  onCleanup(stopPolling);

  const logout = async () => { await ctrl.logout().catch(() => {}); stopPolling(); setAuthed(false); };
  const primary = () => state()?.backends.find((b) => b.id === state()!.primary);

  return (
    <>
      <Switch>
        <Match when={authed() === false}>
          <Login onDone={() => { setAuthed(true); startPolling(); }} />
        </Match>
        <Match when={authed() === true}>
          <header>
            <h1>smaLLMouth Router</h1>
            <Show when={state()}>
              {(s) => (
                <>
                  <span class={'pill ' + (primary() ? 'ready' : 'down')}>
                    <i class="dot" />
                    <span>{primary() ? `Primary: ${primary()!.name} · ${s().online}/${s().total} online` : `No server up · 0/${s().total} online`}</span>
                  </span>
                  <span class="pill" title="High-availability role of the node you are viewing" style={{ color: s().ha.role === 'replica' ? 'var(--warn)' : 'var(--mut)' }}>
                    {s().ha.nodeName} · {s().ha.role === 'replica' ? 'replica (read-only)' : 'config owner'} · v{s().node.version}
                  </span>
                </>
              )}
            </Show>
            <nav>
              <For each={TABS}>{([k, l]) => <button classList={{ on: tab() === k }} onClick={() => pick(k)}>{l}</button>}</For>
            </nav>
            <button class="btn sm" onClick={logout}>Sign out</button>
          </header>
          <main>
            <Show when={pollError()}>
              {(err) => <div class="warnbar">Connection issue: {err()} — retrying automatically…</div>}
            </Show>
            <Show when={state()} fallback={<p class="mut">{pollError() ? 'Waiting for router…' : 'Loading…'}</p>}>
              <Switch>
                <Match when={tab() === 'overview'}><Overview /></Match>
                <Match when={tab() === 'requests'}><Requests /></Match>
                <Match when={tab() === 'usage'}><Usage /></Match>
                <Match when={tab() === 'servers'}><Servers /></Match>
                <Match when={tab() === 'users'}><Users /></Match>
                <Match when={tab() === 'settings'}><Settings /></Match>
              </Switch>
            </Show>
          </main>
        </Match>
      </Switch>

      <Show when={modalView()}>
        {(v) => (
          <div class="modal" onMouseDown={(e) => { if (e.target === e.currentTarget) closeModal(); }}>
            <div class="box">{v()()}</div>
          </div>
        )}
      </Show>
      <For each={toasts()}>{(t, i) => <div class={'toast' + (t.bad ? ' bad' : '')} style={{ bottom: 18 + i() * 52 + 'px' }}>{t.msg}</div>}</For>
    </>
  );
}

export { refresh };
