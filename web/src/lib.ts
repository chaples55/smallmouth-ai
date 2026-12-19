// API client, shared state and formatting helpers.
import { createSignal } from 'solid-js';
import type { ApiError } from './generated/ApiError';
import type { BackendInput } from './generated/BackendInput';
import type { BackendStateView } from './generated/BackendStateView';
import type { BackendView } from './generated/BackendView';
import type { ConfigUpdate } from './generated/ConfigUpdate';
import type { ConfigView } from './generated/ConfigView';
import type { HaUpdate } from './generated/HaUpdate';
import type { HaView } from './generated/HaView';
import type { LoginInput } from './generated/LoginInput';
import type { OkResp } from './generated/OkResp';
import type { OrderInput } from './generated/OrderInput';
import type { RequestRec } from './generated/RequestRec';
import type { StateView } from './generated/StateView';
import type { UsageView } from './generated/UsageView';
import type { UserCreate } from './generated/UserCreate';
import type { UserCreated } from './generated/UserCreated';
import type { UserUpdate } from './generated/UserUpdate';
import type { UserView } from './generated/UserView';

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

async function api<Res, Body = undefined>(method: string, url: string, body?: Body): Promise<Res> {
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
  const j = (await r.json().catch(() => ({}))) as Partial<ApiError>;
  if (!r.ok) throw new ApiFailure(j.error || `HTTP ${r.status}`, r.status);
  return j as Res;
}

/** End-to-end typed control API client backed by ts-rs generated contracts. */
export const ctrl = {
  session: () => api<OkResp>('GET', '/api/session'),
  login: (body: LoginInput) => api<OkResp, LoginInput>('POST', '/api/login', body),
  logout: () => api<OkResp>('POST', '/api/logout'),
  state: () => api<StateView>('GET', '/api/state'),
  requests: (limit = 150) => api<RequestRec[]>('GET', `/api/requests?limit=${limit}`),
  usage: (days: number) => api<UsageView>('GET', `/api/usage?days=${days}`),
  getConfig: () => api<ConfigView>('GET', '/api/config'),
  putConfig: (body: ConfigUpdate) => api<OkResp, ConfigUpdate>('PUT', '/api/config', body),
  addBackend: (body: BackendInput) => api<BackendView, BackendInput>('POST', '/api/backends', body),
  editBackend: (id: string, body: BackendInput) => api<BackendView, BackendInput>('PUT', `/api/backends/${id}`, body),
  delBackend: (id: string) => api<OkResp>('DELETE', `/api/backends/${id}`),
  orderBackends: (body: OrderInput) => api<OkResp, OrderInput>('PUT', '/api/backends/order', body),
  probeBackend: (id: string) => api<BackendView>('POST', `/api/backends/${id}/probe`),
  listUsers: () => api<UserView[]>('GET', '/api/users'),
  addUser: (body: UserCreate) => api<UserCreated, UserCreate>('POST', '/api/users', body),
  editUser: (id: string, body: UserUpdate) => api<UserView, UserUpdate>('PUT', `/api/users/${id}`, body),
  regenUser: (id: string) => api<UserCreated>('POST', `/api/users/${id}/regenerate`),
  delUser: (id: string) => api<OkResp>('DELETE', `/api/users/${id}`),
  getHa: () => api<HaView>('GET', '/api/ha'),
  putHa: (body: HaUpdate) => api<HaView, HaUpdate>('PUT', '/api/ha', body),
  promoteHa: () => api<HaView>('POST', '/api/ha/promote'),
};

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
    setState(await ctrl.state());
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
