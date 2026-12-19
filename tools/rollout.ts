// smaLLMouth rollout tool — builds a release package and rolls it out node by node without cutting streams.
//
//   node tools/rollout.ts package [--target-dir <cargo target>] [--label <text>]
//   node tools/rollout.ts status
//   node tools/rollout.ts update  [--tarball <file>] [--nodes a,b] [--wait-quiet <sec>] [--router-only|--dashboard-only]
//   node tools/rollout.ts rollback [--nodes a,b]
//   node tools/rollout.ts handoff  [--to <node>] [--quiet-ms 3000] [--max-wait <sec>]
//   (every command accepts --fleet <file> instead of deploy/nodes.json)
//
// Transport: plink/pscp when PVE_PASSWORD is set (Windows/PuTTY, passed via -pwfile), otherwise ssh/scp with your key.
// Nodes are described in deploy/nodes.json (see nodes.example.json). Containers are reached through their PVE host (`pct exec`).
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const log = (...a: unknown[]) => console.log(...a);
function die(m: string): never { console.error('ERROR: ' + m); process.exit(1); }

interface NodeDef { name: string; role: 'primary' | 'replica'; pve: string; ctid: number; ip: string; hostkey?: string }
interface Fleet { vip: string; nodes: NodeDef[] }

const SAFE_LABEL = /^[A-Za-z0-9._-]+$/;
function assertSafeLabel(label: string) {
  if (!SAFE_LABEL.test(label)) die(`invalid release label "${label}" (allowed: A-Z, a-z, 0-9, ., _, -)`);
}

/* ───────────── args ───────────── */
const argv = process.argv.slice(2);
const cmd = argv[0] ?? 'help';
const flag = (n: string) => argv.includes('--' + n);
const opt = (n: string, d?: string) => { const i = argv.indexOf('--' + n); return i >= 0 ? argv[i + 1] : d; };

function fleetFile() {
  return opt('fleet') ?? path.join(root, 'deploy', fs.existsSync(path.join(root, 'deploy', 'nodes.json')) ? 'nodes.json' : 'nodes.example.json');
}
function loadFleet(): Fleet {
  return JSON.parse(fs.readFileSync(fleetFile(), 'utf8')) as Fleet;
}
function fleet(): Fleet {
  const j = loadFleet();
  const only = opt('nodes')?.split(',');
  if (only) j.nodes = j.nodes.filter((n) => only.includes(n.name));
  return j;
}

/* ───────────── transport ───────────── */
const pw = process.env.PVE_PASSWORD;
let pwFile: string | null = null;
function getPwFile(): string {
  if (!pwFile) {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'sm-pw-'));
    pwFile = path.join(dir, 'pw');
    fs.writeFileSync(pwFile, pw ?? '', { mode: 0o600 });
    const cleanupPw = () => {
      try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ }
    };
    process.on('exit', cleanupPw);
    process.on('SIGINT', () => { cleanupPw(); process.exit(130); });
    process.on('SIGTERM', () => { cleanupPw(); process.exit(143); });
  }
  return pwFile;
}

function hostArgs(n: NodeDef) {
  return pw
    ? { sh: 'plink', cp: 'pscp', pre: ['-batch', ...(n.hostkey ? ['-hostkey', n.hostkey] : []), '-pwfile', getPwFile()] }
    : { sh: 'ssh', cp: 'scp', pre: ['-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=accept-new'] };
}
/** Run a command on the PVE host. */
function host(n: NodeDef, command: string, opts: { allowFail?: boolean } = {}): string {
  const h = hostArgs(n);
  const r = spawnSync(h.sh, [...h.pre, `root@${n.pve}`, command], { encoding: 'utf8' });
  if (r.status !== 0 && !opts.allowFail) die(`[${n.name}] ${command}\n${r.stdout}${r.stderr}`);
  return (r.stdout ?? '').trim();
}
/** Run a command inside the node's container. No shell quoting: pass plain words only. */
const ct = (n: NodeDef, command: string, opts: { allowFail?: boolean } = {}) => host(n, `pct exec ${n.ctid} -- ${command}`, opts);
function put(n: NodeDef, local: string, remote: string) {
  const h = hostArgs(n);
  const r = spawnSync(h.cp, [...h.pre, local, `root@${n.pve}:${remote}`], { encoding: 'utf8' });
  if (r.status !== 0) die(`[${n.name}] upload failed: ${r.stdout}${r.stderr}`);
}

/* ───────────── node queries ───────────── */
/** Mirrors crates/api-types NodeInfo plus the node's current unix-ms clock. */
interface Info { name: string; role: 'primary' | 'replica'; version: string; startedAt: number; pid: number; draining: boolean; inflight: number; lastActivityAt: number; owner: boolean; now: number }
function info(n: NodeDef): Info | null {
  const out = ct(n, '/usr/local/bin/sm-node info', { allowFail: true });
  const [json, now] = out.split('\n');
  try { return { ...JSON.parse(json), now: Number(now) }; } catch { return null; }
}
function holdsVip(n: NodeDef, vip: string) {
  return ct(n, 'ip -4 -o addr show dev eth0', { allowFail: true }).includes(vip + '/');
}
async function vipHealth(vip: string): Promise<boolean> {
  try {
    const r = await fetch(`http://${vip}:8000/health`, { signal: AbortSignal.timeout(3000) });
    if (!r.ok) return false;
    return (await r.text()).includes('"ok"');
  } catch {
    return false;
  }
}

async function waitQuiet(n: NodeDef, quietMs: number, maxWaitSec: number, hard: boolean): Promise<boolean> {
  const t0 = Date.now();
  let lastShown = 0;
  for (;;) {
    const i = info(n);
    if (!i) { log(`  [${n.name}] cannot read node info`); return !hard; }
    const idle = i.now - i.lastActivityAt;
    if (i.inflight === 0 && idle >= quietMs) return true;
    if (Date.now() - lastShown > 5000) { log(`  [${n.name}] waiting for a quiet window — ${i.inflight} request(s) running, last activity ${Math.round(idle / 1000)} s ago`); lastShown = Date.now(); }
    if (Date.now() - t0 > maxWaitSec * 1000) return false;
    await sleep(500);
  }
}

/* ───────────── package ───────────── */
function cargoVersion() {
  return /^version\s*=\s*"([^"]+)"/m.exec(fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8').split('[workspace.package]')[1])![1];
}
function pack(): string {
  const targetDir = opt('target-dir') ?? process.env.CARGO_TARGET_DIR ?? path.join(root, 'target');
  const bin = path.join(targetDir, 'x86_64-unknown-linux-musl', 'release');
  for (const f of ['smallmouth-router', 'smallmouth-dashboard']) if (!fs.existsSync(path.join(bin, f))) die(`missing ${path.join(bin, f)} — build with: cargo zigbuild --release --target x86_64-unknown-linux-musl`);
  const web = path.join(root, 'web', 'dist');
  if (!fs.existsSync(path.join(web, 'index.html'))) die('web/dist missing — run: npm run build:web');
  const stamp = new Date().toISOString().replace(/[-:T]/g, '').slice(0, 12);
  const label = opt('label') ?? `${cargoVersion()}-${stamp}`;
  assertSafeLabel(label);
  const stage = fs.mkdtempSync(path.join(os.tmpdir(), 'sm-release-'));
  const dir = path.join(stage, label);
  fs.mkdirSync(path.join(dir, 'systemd'), { recursive: true });
  for (const f of ['smallmouth-router', 'smallmouth-dashboard']) fs.copyFileSync(path.join(bin, f), path.join(dir, f));
  fs.cpSync(web, path.join(dir, 'web'), { recursive: true });
  for (const f of ['sm-node', 'install-node.sh', 'keepalived.conf.tmpl']) fs.copyFileSync(path.join(root, 'deploy', 'node', f), path.join(dir, f));
  for (const f of fs.readdirSync(path.join(root, 'deploy', 'systemd'))) fs.copyFileSync(path.join(root, 'deploy', 'systemd', f), path.join(dir, 'systemd', f));
  const outDir = path.join(root, 'dist');
  fs.mkdirSync(outDir, { recursive: true });
  const out = path.join(outDir, `smallmouth-${label}.tar.gz`);
  execFileSync('tar', ['--format', 'ustar', '-czf', out, '-C', stage, label]);
  fs.rmSync(stage, { recursive: true, force: true });
  log(`packaged ${label}  →  ${out}  (${(fs.statSync(out).size / 1e6).toFixed(1)} MB)`);
  return out;
}
const labelOf = (tarball: string) => {
  const label = path.basename(tarball).replace(/^smallmouth-/, '').replace(/\.tar\.gz$/, '');
  assertSafeLabel(label);
  return label;
};

/* ───────────── commands ───────────── */
function upload(n: NodeDef, tarball: string) {
  const label = labelOf(tarball);
  const base = path.basename(tarball);
  assertSafeLabel(base);
  const remote = `/root/smallmouth-releases/${base}`;
  host(n, 'mkdir -p /root/smallmouth-releases');
  put(n, tarball, remote);
  host(n, `pct push ${n.ctid} ${remote} /tmp/${base}`);
  ct(n, 'mkdir -p /opt/smallmouth/releases');
  ct(n, `tar -xzf /tmp/${base} -C /opt/smallmouth/releases`);
  const d = `/opt/smallmouth/releases/${label}`;
  ct(n, `chmod +x ${d}/sm-node ${d}/smallmouth-router ${d}/smallmouth-dashboard`);
  ct(n, `rm -f /tmp/${base}`);
  // Keep only the 5 newest tarballs on the PVE host
  host(n, 'ls -1t /root/smallmouth-releases/smallmouth-*.tar.gz 2>/dev/null | tail -n +6 | xargs -r rm -f', { allowFail: true });
  return label;
}

async function update() {
  const f = fleet();
  const tarball = opt('tarball') ?? pack();
  const label = labelOf(tarball);
  const order = [...f.nodes].sort((a, b) => (a.role === 'replica' ? 0 : 1) - (b.role === 'replica' ? 0 : 1)); // standby first
  const quietSec = Number(opt('wait-quiet', '60'));
  for (const n of order) {
    log(`\n── ${n.name} (${n.role}) ──`);
    if (!info(n)) die(`[${n.name}] router is not answering — fix it before rolling an update out`);
    log(`  uploading ${label}`);
    upload(n, tarball);
    if (quietSec > 0) {
      const q = await waitQuiet(n, 3000, quietSec, false);
      log(q ? '  quiet window reached' : `  no quiet window within ${quietSec} s — continuing (the swap never cuts a running stream)`);
    }
    if (!flag('router-only')) log('  ' + ct(n, `/opt/smallmouth/releases/${label}/sm-node dashboard ${label}`).replace(/\n/g, '\n  '));
    if (!flag('dashboard-only')) {
      const r = spawnSync(hostArgs(n).sh, [...hostArgs(n).pre, `root@${n.pve}`, `pct exec ${n.ctid} -- /opt/smallmouth/releases/${label}/sm-node activate ${label}`], { encoding: 'utf8' });
      log('  ' + (r.stdout + r.stderr).trim().replace(/\n/g, '\n  '));
      if (r.status !== 0) die(`[${n.name}] update failed — the previous release is still serving on this node`);
      const i = info(n);
      if (!i || !i.owner) {
        log('  post-check failed — rolling this node back');
        ct(n, '/usr/local/bin/sm-node rollback', { allowFail: true });
        die(`[${n.name}] rolled back`);
      }
      log(`  now running ${i.version}`);
    }
    if (!(await vipHealth(f.vip))) log(`  note: VIP ${f.vip} did not answer /health just now`);
  }
  log('\nrollout complete.');
}

async function status() {
  const f = fleet();
  for (const n of f.nodes) {
    log(`\n── ${n.name} (${n.role}, ${n.ip}) ${holdsVip(n, f.vip) ? '[holds VIP ' + f.vip + ']' : ''}`);
    log(ct(n, '/usr/local/bin/sm-node status', { allowFail: true }) || '  (unreachable)');
  }
  log(`\nVIP ${f.vip}: ${(await vipHealth(f.vip)) ? 'healthy' : 'NOT answering'}`);
}

function rollback() {
  for (const n of fleet().nodes) { log(`\n── ${n.name} ──`); log(ct(n, '/usr/local/bin/sm-node rollback')); }
}

/** Move the VIP to the other node — only inside a quiet window, because a TCP stream cannot follow a VIP move. */
async function handoff() {
  const f = fleet();
  const all = loadFleet();
  const holder = all.nodes.find((n) => holdsVip(n, f.vip));
  if (!holder) die(`no node currently holds ${f.vip}`);
  const target = opt('to') ? all.nodes.find((n) => n.name === opt('to')) : all.nodes.find((n) => n !== holder);
  if (!target) die('target node not found');
  if (target === holder) die(`${holder!.name} already holds the VIP`);
  const h = holder!, t = target!;
  if (!info(t)) die(`[${t.name}] is not serving — refusing to move the VIP onto it`);
  const quietMs = Number(opt('quiet-ms', '3000'));
  log(`waiting for a quiet window on ${h.name} (no requests for ${quietMs} ms)…`);
  if (!(await waitQuiet(h, quietMs, Number(opt('max-wait', '600')), true))) die('no quiet window in time — nothing was moved');
  const t0 = Date.now();
  ct(h, 'systemctl stop keepalived'); // priority-0 advert → the peer takes over immediately
  let moved = false;
  while (Date.now() - t0 < 15000) { if (holdsVip(t, f.vip)) { moved = true; break; } await sleep(100); }
  ct(h, 'systemctl start keepalived'); // nopreempt: comes back as BACKUP
  if (!moved) die(`the VIP did not appear on ${t.name} within 15 s — check keepalived on both nodes`);
  log(`VIP now on ${t.name} after ${Date.now() - t0} ms; VIP health: ${(await vipHealth(f.vip)) ? 'ok' : 'NOT answering'}`);
}

switch (cmd) {
  case 'package': pack(); break;
  case 'status': await status(); break;
  case 'update': await update(); break;
  case 'rollback': rollback(); break;
  case 'handoff': await handoff(); break;
  default: log(fs.readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n').slice(0, 11).join('\n'));
}
