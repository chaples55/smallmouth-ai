// Sends a steady trickle of chat requests (streamed and not) and reports anything that failed.
//   node tools/loadwatch.ts <base-url> <api-key> <seconds> [intervalMs]
const [base = 'http://127.0.0.1:8000', key = '', secs = '30', gap = '100'] = process.argv.slice(2);
const end = Date.now() + Number(secs) * 1000;
let ok = 0, bad = 0;
const errors: string[] = [];
let i = 0;
while (Date.now() < end) {
  const stream = i++ % 2 === 0;
  try {
    const r = await fetch(base + '/v1/chat/completions', {
      method: 'POST', headers: { 'content-type': 'application/json', authorization: 'Bearer ' + key },
      body: JSON.stringify({ stream, messages: [{ role: 'user', content: 'ping' }] }), signal: AbortSignal.timeout(5000),
    });
    const t = await r.text();
    if (r.status === 200 && (!stream || t.includes('[DONE]'))) ok++; else { bad++; errors.push(`HTTP ${r.status} stream=${stream}`); }
  } catch (e) { bad++; errors.push(String((e as Error).message)); }
  await new Promise((r) => setTimeout(r, Number(gap)));
}
console.log(JSON.stringify({ ok, bad, errors: errors.slice(0, 10) }));
