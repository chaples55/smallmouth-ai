import { For, createResource, createSignal } from 'solid-js';
import type { NamedUsage } from '../generated/NamedUsage';
import type { UsageView } from '../generated/UsageView';
import { api, fmt, ms, tick } from '../lib';

const RANGES: [number, string][] = [[1, 'Today'], [7, '7 days'], [30, '30 days'], [0, 'All time']];

function Table(props: { title: string; rows: NamedUsage[] }) {
  const max = () => Math.max(1, ...props.rows.map((r) => r.req));
  const sorted = () => [...props.rows].sort((a, b) => b.req - a.req);
  return (
    <div class="panel">
      <h2>{props.title}</h2>
      <div class="scroll">
        <table>
          <thead>
            <tr><th>Name</th><th>Share</th><th class="num">Requests</th><th class="num">Errors</th><th class="num">Fallback replies</th><th class="num">In tokens</th><th class="num">Out tokens</th><th class="num">Avg tok/s</th><th class="num">Avg TTFB</th></tr>
          </thead>
          <tbody>
            <For each={sorted()} fallback={<tr><td colSpan={9} class="mut">No data in this range.</td></tr>}>
              {(r) => (
                <tr>
                  <td>{r.name}</td>
                  <td><div class="bar"><i style={{ width: (r.req / max()) * 100 + '%' }} /></div></td>
                  <td class="num">{fmt(r.req)}</td>
                  <td class={'num ' + (r.err ? 'bad' : '')}>{fmt(r.err)}</td>
                  <td class="num">{fmt(r.fake)}</td>
                  <td class="num">{fmt(r.pt)}</td>
                  <td class="num">{fmt(r.ct)}</td>
                  <td class="num">{r.tps ?? '–'}</td>
                  <td class="num">{ms(r.ttfb)}</td>
                </tr>
              )}
            </For>
          </tbody>
        </table>
      </div>
    </div>
  );
}

export default function Usage() {
  const [days, setDays] = createSignal(+(localStorage.getItem('udays') ?? 1));
  const [u] = createResource(() => [tick(), days()] as const, ([, d]) => api<UsageView>('GET', '/api/usage?days=' + d));
  const pick = (d: number) => { setDays(d); localStorage.setItem('udays', String(d)); };
  const dmax = () => Math.max(1, ...(u.latest?.daily ?? []).map((d) => d.req));
  return (
    <>
      <div class="row" style={{ 'margin-bottom': '14px' }}>
        <span class="mut">Range</span>
        <For each={RANGES}>{([d, l]) => <button class={'btn sm' + (days() === d ? ' pri' : '')} onClick={() => pick(d)}>{l}</button>}</For>
      </div>
      <Table title="Per-server usage" rows={u.latest?.backends ?? []} />
      <Table title="Per-user usage" rows={u.latest?.users ?? []} />
      <div class="panel">
        <h2>Daily requests (last 30 days)</h2>
        <For each={u.latest?.daily ?? []} fallback={<span class="mut">No data yet.</span>}>
          {(d) => (
            <div class="row" style={{ margin: '3px 0' }}>
              <span class="mono mut" style={{ width: '90px' }}>{d.day}</span>
              <div class="bar grow"><i style={{ width: (d.req / dmax()) * 100 + '%' }} /></div>
              <span style={{ width: '70px', 'text-align': 'right' }}>{fmt(d.req)}</span>
              <span class="mut" style={{ width: '140px', 'text-align': 'right' }}>{fmt(d.ct)} out tok</span>
            </div>
          )}
        </For>
      </div>
    </>
  );
}
