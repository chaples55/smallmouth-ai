import { Show, createEffect, createResource, createSignal, type JSX } from 'solid-js';
import type { ConfigView } from '../generated/ConfigView';
import type { HaRole } from '../generated/HaRole';
import type { HaView } from '../generated/HaView';
import type { ReasoningMode } from '../generated/ReasoningMode';
import { ago, ctrl, guard, isReplica, refresh, toast } from '../lib';

function parseNum(label: string, raw: string): number {
  const trimmed = raw.trim();
  if (!trimmed) throw new Error(`${label} is required`);
  const n = Number(trimmed);
  if (!Number.isFinite(n) || n < 0) throw new Error(`${label} must be a valid non-negative number`);
  return Math.round(n);
}

/** Hold the form values separately from the server copy so the 2 s refresh never overwrites typing. */
function Form(props: { c: ConfigView; ha: HaView; onReload: () => Promise<void> }) {
  const initCfg = (c: ConfigView) => ({
    model: c.publicModelName, ctx: String(c.contextWindow), msg: c.noServerMessage, rmode: c.reasoning.mode as ReasoningMode, rval: c.reasoning.value,
    iu: c.injectStreamUsage, mb: String(c.maxBodyMB), bw: String(c.busyWaitMs), pint: String(c.probe.intervalMs), pto: String(c.probe.timeoutMs),
    pft: String(c.probe.failThreshold), pbg: String(c.probe.busyGraceMs), pdi: String(c.probe.deepIntervalMs), pw: '',
  });
  const initHa = (ha: HaView) => ({ name: ha.nodeName, role: ha.role as HaRole, peer: ha.peerUrl, tok: ha.syncToken });

  const [s, setS] = createSignal(initCfg(props.c));
  const [h, setH] = createSignal(initHa(props.ha));
  createEffect(() => setS(initCfg(props.c)));
  createEffect(() => setH(initHa(props.ha)));

  const set = <K extends keyof ReturnType<typeof s>>(k: K, v: ReturnType<typeof s>[K]) => setS((o) => ({ ...o, [k]: v }));
  const setHa = <K extends keyof ReturnType<typeof h>>(k: K, v: ReturnType<typeof h>[K]) => setH((o) => ({ ...o, [k]: v }));
  const text = (k: 'model' | 'ctx' | 'rval' | 'mb' | 'bw' | 'pint' | 'pto' | 'pft' | 'pbg' | 'pdi', type = 'text'): JSX.Element =>
    <input type={type} value={s()[k]} onInput={(e) => set(k, e.currentTarget.value)} />;

  const saveHa = guard(async () => {
    await ctrl.putHa({ nodeName: h().name, role: h().role, peerUrl: h().peer, syncToken: h().tok });
    toast('HA settings saved');
    await Promise.all([refresh(), props.onReload()]);
  });
  const promote = guard(async () => {
    if (!confirm('Promote this node? Only do this if the old primary is gone — two primaries will diverge.')) return;
    await ctrl.promoteHa();
    await Promise.all([refresh(), props.onReload()]);
    toast('This node is now the primary');
  });
  const save = guard(async () => {
    const v = s();
    await ctrl.putConfig({
      publicModelName: v.model,
      contextWindow: parseNum('Context window', v.ctx),
      noServerMessage: v.msg,
      reasoning: { mode: v.rmode, value: v.rval },
      injectStreamUsage: v.iu,
      maxBodyMB: parseNum('Max request body', v.mb),
      busyWaitMs: parseNum('Max wait on busy primary', v.bw),
      probe: {
        intervalMs: parseNum('Probe interval', v.pint),
        timeoutMs: parseNum('Probe timeout', v.pto),
        failThreshold: parseNum('Timeouts before down', v.pft),
        busyGraceMs: parseNum('Busy grace', v.pbg),
        deepIntervalMs: parseNum('Deep probe interval', v.pdi),
      },
      ...(v.pw ? { newAdminPassword: v.pw } : {}),
    });
    set('pw', '');
    toast('Settings saved');
    await Promise.all([refresh(), props.onReload()]);
  });

  return (
    <>
      <div class="panel">
        <h2>High availability</h2>
        <p class="mut" style={{ 'margin-top': '0' }}>Two routers (one per host) share a virtual IP. The <b>primary</b> owns users, keys and settings; the <b>replica</b> mirrors them every 5 s and is read-only. Usage stats are kept per node.</p>
        <div class="grid" style={{ 'grid-template-columns': 'repeat(auto-fit,minmax(240px,1fr))', gap: '14px' }}>
          <div><label>This node's name</label><input value={h().name} onInput={(e) => setHa('name', e.currentTarget.value)} /></div>
          <div>
            <label>Role</label>
            <select value={h().role} onChange={(e) => setHa('role', e.currentTarget.value as HaRole)}>
              <option value="primary">Primary (owns config)</option>
              <option value="replica">Replica (mirrors a primary)</option>
            </select>
          </div>
          <div><label>Primary's control URL (replica only)</label><input value={h().peer} placeholder="http://10.0.0.21:8002" onInput={(e) => setHa('peer', e.currentTarget.value)} /></div>
          <div><label>Sync token (must match the primary's)</label><input class="mono" value={h().tok} onInput={(e) => setHa('tok', e.currentTarget.value)} /></div>
        </div>
        <p class="mut">
          Peer sync:{' '}
          {props.ha.role === 'replica'
            ? props.ha.syncOk ? <><span class="ok">OK</span> · last {ago(props.ha.lastSyncAt)}</> : props.ha.syncOk === false ? <span class="bad">failing — {props.ha.syncError}</span> : 'pending'
            : 'n/a (this node is the primary)'}
        </p>
        <div class="row">
          <button class="btn" onClick={saveHa}>Save HA settings</button>
          <Show when={props.ha.role === 'replica'}><button class="btn pri" onClick={promote}>Promote this node to primary</button></Show>
        </div>
      </div>

      <Show when={isReplica()}>
        <div class="warnbar">This node is a read-only replica — configuration edits below must be made on the primary (or promote this node first).</div>
      </Show>

      <div class="panel">
        <h2>Public model</h2>
        <div class="grid" style={{ 'grid-template-columns': 'repeat(auto-fit,minmax(260px,1fr))', gap: '14px' }}>
          <div><label>Model name shown to every client</label>{text('model')}</div>
          <div><label>Context window (tokens) — advertised in /v1/models</label>{text('ctx', 'number')}</div>
        </div>
        <p class="mut">All servers are assumed to share this context size. Make sure it matches how you launch each engine.</p>
      </div>

      <div class="panel">
        <h2>"No server available" message</h2>
        <textarea rows={3} value={s().msg} onInput={(e) => set('msg', e.currentTarget.value)} />
        <p class="mut">Sent as a normal assistant reply (streamed or not) when no server is ready.</p>
      </div>

      <div class="panel">
        <h2>Reasoning effort</h2>
        <div class="row">
          <select class="sel" value={s().rmode} onChange={(e) => set('rmode', e.currentTarget.value as ReasoningMode)}>
            <option value="server-default">Server default (strip client overrides — each server uses its own max)</option>
            <option value="passthrough">Pass client value through</option>
            <option value="force">Force a value</option>
          </select>
          <div style={{ width: '140px' }}>{text('rval')}</div>
        </div>
        <p class="mut">Default strips <code>reasoning_effort</code>, <code>reasoning</code>, <code>thinking</code> and template thinking flags from requests so the server's own (maximum) default applies. The value box is only used for "Force".</p>
      </div>

      <div class="panel">
        <h2>Health probing &amp; routing</h2>
        <div class="grid" style={{ 'grid-template-columns': 'repeat(auto-fit,minmax(200px,1fr))', gap: '14px' }}>
          <div><label>Probe interval (ms)</label>{text('pint', 'number')}</div>
          <div><label>Probe timeout (ms)</label>{text('pto', 'number')}</div>
          <div><label>Timeouts before "down"</label>{text('pft', 'number')}</div>
          <div><label>Busy grace while serving (ms)</label>{text('pbg', 'number')}</div>
          <div><label>Deep probe interval (ms)</label>{text('pdi', 'number')}</div>
          <div><label>Max wait on a busy (429) primary (ms)</label>{text('bw', 'number')}</div>
          <div><label>Max request body (MB)</label>{text('mb', 'number')}</div>
        </div>
        <label><input type="checkbox" checked={s().iu} onChange={(e) => set('iu', e.currentTarget.checked)} /> Request token usage on streamed chat completions (accurate per-user token counts; the extra chunk is hidden from clients that didn't ask for it)</label>
      </div>

      <div class="panel">
        <h2>Admin password</h2>
        <Show when={!props.c.adminPasswordFromEnv} fallback={<p class="mut">Set via the ADMIN_PASSWORD environment variable.</p>}>
          <input type="password" placeholder="New password (min 8 chars) — leave blank to keep" autocomplete="new-password" value={s().pw} onInput={(e) => set('pw', e.currentTarget.value)} />
        </Show>
      </div>
      <button class="btn pri" disabled={isReplica()} onClick={save}>Save settings</button>
    </>
  );
}

export default function Settings() {
  // fetched on tab open and explicitly refetched after saves/promote — never polled, so typing is never clobbered
  const [data, { refetch }] = createResource(async () => ({ c: await ctrl.getConfig(), ha: await ctrl.getHa() }));
  const reload = async () => { await refetch(); };
  return <Show when={data()} fallback={<p class="mut">Loading…</p>}>{(d) => <Form c={d().c} ha={d().ha} onReload={reload} />}</Show>;
}
