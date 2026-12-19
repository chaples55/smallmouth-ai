import { For, createResource } from 'solid-js';
import type { RequestRec } from '../generated/RequestRec';
import { api, clock, fmt, ms, tick } from '../lib';

export default function Requests() {
  const [rows] = createResource(tick, () => api<RequestRec[]>('GET', '/api/requests?limit=150'));
  return (
    <div class="panel">
      <h2>Recent requests <span class="mut" style={{ 'text-transform': 'none', 'letter-spacing': '0' }}>(newest first · speeds are decode tok/s)</span></h2>
      <div class="scroll">
        <table>
          <thead>
            <tr><th>Time</th><th>User</th><th>Server</th><th>Endpoint</th><th>Status</th><th class="num">TTFB</th><th class="num">Total</th><th class="num">In tok</th><th class="num">Out tok</th><th class="num">tok/s</th><th class="num">Prompt tok/s</th></tr>
          </thead>
          <tbody>
            <For each={rows.latest ?? []} fallback={<tr><td colSpan={11} class="mut">No requests yet.</td></tr>}>
              {(r) => (
                <tr>
                  <td>{clock(r.ts)}</td>
                  <td>{r.userName}</td>
                  <td>{r.fake ? <span class="warn">fallback reply</span> : r.backendName ?? '–'}</td>
                  <td class="mono">{r.path.replace('/v1', '')}{r.stream ? ' ⇢' : ''}</td>
                  <td class={r.status >= 500 || r.error ? 'bad' : r.status >= 400 ? 'warn' : 'ok'}>{r.status || '–'}{r.error ? ' ' + r.error : ''}</td>
                  <td class="num">{ms(r.ttfbMs)}</td>
                  <td class="num">{ms(r.totalMs)}</td>
                  <td class="num">{fmt(r.pt)}</td>
                  <td class="num">{fmt(r.ct)}</td>
                  <td class="num">{r.tps ?? '–'}</td>
                  <td class="num">{r.ptps ?? '–'}</td>
                </tr>
              )}
            </For>
          </tbody>
        </table>
      </div>
    </div>
  );
}
