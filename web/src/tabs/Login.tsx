import { createSignal } from 'solid-js';
import { api } from '../lib';

export default function Login(props: { onDone: () => void }) {
  const [pw, setPw] = createSignal('');
  const [err, setErr] = createSignal('');
  const go = async () => {
    try {
      await api('POST', '/api/login', { password: pw() });
      props.onDone();
    } catch (e) {
      setErr((e as Error).message);
    }
  };
  return (
    <div class="login panel">
      <h1>smaLLMouth Router</h1>
      <label>Admin password</label>
      <input type="password" autofocus value={pw()} onInput={(e) => setPw(e.currentTarget.value)} onKeyDown={(e) => e.key === 'Enter' && go()} />
      <div class="row" style={{ 'margin-top': '12px' }}>
        <button class="btn pri" onClick={go}>Sign in</button>
        <span class="bad">{err()}</span>
      </div>
    </div>
  );
}
