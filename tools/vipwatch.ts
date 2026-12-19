// Polls a URL every 50 ms and reports every outage (how long nothing answered). Used to measure VIP swap time.
//   node tools/vipwatch.ts http://10.0.0.50:8000/health 60
const url = process.argv[2] ?? 'http://127.0.0.1:8000/health';
const seconds = Number(process.argv[3] ?? 30);
const start = Date.now();
let downSince: number | null = null;
let probes = 0, fails = 0;
const outages: { at: number; ms: number }[] = [];
while (Date.now() - start < seconds * 1000) {
  const t = Date.now();
  let up = false;
  try { const r = await fetch(url, { signal: AbortSignal.timeout(400) }); up = r.ok; await r.text(); } catch { up = false; }
  probes++;
  if (!up) { fails++; if (downSince === null) downSince = t; }
  else if (downSince !== null) { outages.push({ at: downSince - start, ms: t - downSince }); downSince = null; }
  const wait = 50 - (Date.now() - t);
  if (wait > 0) await new Promise((r) => setTimeout(r, wait));
}
if (downSince !== null) outages.push({ at: downSince - start, ms: Date.now() - downSince });
console.log(JSON.stringify({ url, probes, fails, outages }, null, 1));
