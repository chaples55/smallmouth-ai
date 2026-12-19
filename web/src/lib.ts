// API client, shared state and formatting helpers.
import { createSignal } from 'solid-js';
import type { StateView } from './generated/StateView';
import type { BackendStateView } from './generated/BackendStateView';

export class ApiFailure extends Error {
  status: number;
  constructor(message: string, status: number) {
    super(message);
    this.status = status;
  }
}

export const [authed, setAuthed] = createSignal<boolean | null>(null); // null while checking
export const [state, setState] = createSignal<StateView | null>(null);
/** Bumps on every successful poll; tabs key their own fetches on it. */
export const [tick, setTick] = createSignal(0);

export async function api<T = unknown>(method: string, url: string, body?: unknown): Promise<T> {
  const r = await fetch(url, {
    method,
    headers: body !== undefined ? { 'content-type': 'application/json' } : {},
    body: body !== undefined ? JSON.stringify(body) : undefined,
    credentials: 'same-origin',
  });
  if (r.status === 401 && url !== '/api/login') {
    setAuthed(false);
    throw new ApiFailure('login required', 401);
  }
  const j = (await r.json().catch(() => ({}))) as { error?: string };
  if (!r.ok) throw new ApiFailure(j.error || `HTTP ${r.status}`, r.status);
  return j as T;
}

/* toasts + modal host */
export const [toasts, setToasts] = createSignal<{ id: number; msg: string; bad: boolean }[]>([]);
let toastId = 0;
export function toast(msg: string, bad = false) {
  const id = ++toastId;
  setToasts((t) => [...t, { id, msg, bad }]);
  setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), bad ? 5000 : 2500);
}
export const guard = <A extends unknown[]>(fn: (...a: A) => Promise<void>) => async (...a: A) => {
  try { await fn(...a); } catch (e) { toast((e as Error).message, true); }
};

export const [modalView, setModalView] = createSignal<(() => import('solid-js').JSX.Element) | null>(null);
export const openModal = (view: () => import('solid-js').JSX.Element) => setModalView(() => view);
export const closeModal = () => setModalView(null);

/* polling */
let timer: ReturnType<typeof setInterval> | undefined;
export async function refresh() {
  try {
    setState(await api<StateView>('GET', '/api/state'));
    setTick((t) => t + 1);
  } catch { /* 401 handled in api(); network errors keep the last state */ }
}
export function startPolling() {
  stopPolling();
  void refresh();
  timer = setInterval(refresh, 2000);
}
export function stopPolling() {
  if (timer) clearInterval(timer);
  timer = undefined;
}

/* formatting */
export const fmt = (n: number | null | undefined) => (n == null ? '–' : Number(n).toLocaleString());
export const ms = (n: number | null | undefined) => (n == null ? '–' : n < 1000 ? Math.round(n) + ' ms' : (n / 1000).toFixed(n < 10000 ? 2 : 1) + ' s');
export const ago = (t: number | null | undefined) => {
  if (!t) return '–';
  const s = Math.round((Date.now() - t) / 1000);
  return s < 60 ? s + 's ago' : s < 3600 ? Math.floor(s / 60) + 'm ago' : s < 86400 ? Math.floor(s / 3600) + 'h ago' : Math.floor(s / 86400) + 'd ago';
};
export const clock = (t: number) => new Date(t).toLocaleTimeString([], { hour12: false });
export const stateCls = (b: BackendStateView) => (!b.enabled ? '' : b.ready ? 'ready' : b.status === 'loading' ? 'loading' : 'down');
export const stateTxt = (b: BackendStateView) => (!b.enabled ? 'disabled' : b.ready ? 'ready' : b.status === 'loading' ? 'loading' : 'offline');
export const isReplica = () => state()?.ha.role === 'replica';
