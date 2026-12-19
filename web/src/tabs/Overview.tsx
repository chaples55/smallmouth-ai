import { For, Show } from 'solid-js';
import { ago, clock, fmt, ms, state, stateCls, stateTxt } from '../lib';

export default function Overview() {
  const s = () => state()!;
  const today = () => s().backends.reduce((a, b) => a + b.today.req, 0);
  const primary = () => s().backends.find((b) => b.id === s().primary);
  return (
    <>
      <div class="grid tiles">
        <div class="tile"><div class="l">Servers online</div><div class={'v ' + (s().online ? 'ok' : 'bad')}>{s().online} / {s().total}</div></div>
        <div class="tile"><div class="l">Current primary</div><div class="v" style={{ 'font-size': '20px' }}>{primary()?.name ?? '— none —'}</div></div>
        <div class="tile"><div class="l">In flight</div><div class="v">{s().inflight}</div></div>
        <div class="tile"><div class="l">Requests today</div><div class="v">{fmt(today())}</div></div>
      </div>
      <div class="panel">
        <h2>Servers (priority order)</h2>
        <div class="grid cards">
          <For each={s().backends}>
            {(b, i) => (
              <div class={'card' + (b.id === s().primary ? ' primary' : '')}>
                <span class="rank">#{i() + 1}</span>
                <div class="name">
                  <span class={stateCls(b)}><i class="dot" /></span>
                  {b.name} <Show when={b.id === s().primary}><span class="badge">PRIMARY</span></Show>
                </div>
                <div class="url">{b.url}</div>
                <div class="kv">
                  <span>Status</span>
                  <span class={b.ready ? 'ok' : b.status === 'loading' ? 'warn' : 'bad'}>{stateTxt(b)}{b.reason && !b.ready && b.enabled ? ' — ' + b.reason : ''}</span>
                  <span>Serving</span><span class="mono">{b.served ?? '–'}</span>
                  <span>In flight</span><span>{b.inflight}</span>
                  <span>Today</span><span>{fmt(b.today.req)} req · {fmt(b.today.ct)} out tok</span>
                  <span>Avg speed</span><span>{b.today.tps != null ? b.today.tps + ' tok/s' : '–'} {b.today.ttfb != null ? '· TTFB ' + ms(b.today.ttfb) : ''}</span>
                  <span>Probe</span><span class="mut">{ago(b.lastProbeAt)} · {b.probeMs != null ? b.probeMs + ' ms' : '–'}</span>
                </div>
              </div>
            )}
          </For>
        </div>
      </div>
      <div class="panel">
        <h2>Recent events</h2>
        <For each={s().events} fallback={<div class="mut">No events yet.</div>}>
          {(e) => (
            <div class="ev">
              <time>{clock(e.ts)}</time>
              <span class={e.type === 'online' ? 'ok' : e.type === 'offline' ? 'bad' : 'mut'}>{e.msg}</span>
            </div>
          )}
        </For>
      </div>
    </>
  );
}
