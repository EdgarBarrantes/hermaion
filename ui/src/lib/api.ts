// Typed client for the REST routes. Same origin, relative URLs.
import type { LabPorts, Attack, AttackDetail, AttackResult, AttackSetup, Extension, Flow, FlowDetail, FlowQuery, InterceptItem, InterceptState, RepeaterTab, ReplaceRule, Scope, Settings, SitemapHost, Status, Target, WsMessage } from './types';

export class ApiError extends Error {
  constructor(message: string, readonly status: number) {
    super(message);
  }
}

async function call<T>(method: string, path: string, body?: unknown, signal?: AbortSignal, keepalive = false): Promise<T> {
  // The backend answers nothing under /api without it, so no other page can ask.
  const headers: Record<string, string> = { 'X-Hermaion': '1' };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  let res: Response;
  try {
    const json = body === undefined ? undefined : JSON.stringify(body);
    // The browser refuses a keepalive request over 64 KiB, so a larger one is sent as usual.
    res = await fetch('/api' + path, { method, headers, body: json, signal, keepalive: keepalive && new Blob([json ?? '']).size <= 60_000 });
  } catch (e) {
    if (signal?.aborted) throw e;
    throw new ApiError('Cannot reach Hermaion. Check that it is still running.', 0);
  }
  const text = await res.text();
  let data: unknown = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    if (res.ok) throw new ApiError('Hermaion sent a reply that is not JSON.', res.status);
  }
  if (!res.ok) throw new ApiError((data as { error?: string } | null)?.error ?? `Request failed (${res.status}).`, res.status);
  return data as T;
}

function query(params: Record<string, unknown>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== '' && v !== false) q.set(k, v === true ? '1' : String(v));
  }
  const s = q.toString();
  return s ? '?' + s : '';
}

/** `confirm_requests`: the number of requests, sent only once the user has confirmed it. */
export type AttackSpec = AttackSetup & { payload_sets: string[][]; confirm_requests?: number };

export const api = {
  status: () => call<Status>('GET', '/status'),
  flows: (p: FlowQuery & { limit?: number; before_id?: number; after_id?: number }, signal?: AbortSignal) =>
    call<{ flows: Flow[]; total: number }>('GET', '/flows' + query(p), undefined, signal),
  flow: (id: number, signal?: AbortSignal) => call<FlowDetail>('GET', `/flows/${id}`, undefined, signal),
  annotate: (id: number, patch: { comment?: string; highlight?: string | null }) => call<Flow>('PATCH', `/flows/${id}`, patch),
  // The contract allows a body or a query. Both are sent so a selective delete can never
  // be read as "delete everything" by a server that looks at only one of them.
  deleteFlows: (ids?: number[]) =>
    call<{ deleted: number }>('DELETE', '/flows' + query({ ids: ids?.join(',') }), ids ? { ids } : undefined),
  wsMessages: (id: number, after_id?: number, limit = 1000) =>
    call<{ messages: WsMessage[]; more?: boolean }>('GET', `/flows/${id}/ws` + query({ after_id, limit })),
  sitemap: (scope_only: boolean) => call<{ hosts: SitemapHost[] }>('GET', '/sitemap' + query({ scope_only })),
  // Without the messages: each is read when it is opened.
  intercept: () => call<InterceptState>('GET', '/intercept?bodies=0'),
  interceptItem: (id: number) => call<InterceptItem>('GET', `/intercept/${id}`),
  setIntercept: (p: { enabled?: boolean; responses?: boolean; scope_only?: boolean }) => call<InterceptState>('PUT', '/intercept?bodies=0', p),
  forward: (id: number, raw_b64?: string) => call<{ ok: boolean }>('POST', `/intercept/${id}/forward`, raw_b64 === undefined ? {} : { raw_b64 }),
  drop: (id: number) => call<{ ok: boolean }>('POST', `/intercept/${id}/drop`, {}),
  forwardAll: () => call<{ forwarded: number }>('POST', '/intercept/forward_all', {}),
  scope: () => call<Scope>('GET', '/scope'),
  setScope: (s: Scope) => call<Scope>('PUT', '/scope', s),
  rules: () => call<ReplaceRule[]>('GET', '/rules'),
  setRules: (r: ReplaceRule[]) => call<ReplaceRule[]>('PUT', '/rules', r),
  send: (p: { target: Target; raw_b64: string; update_content_length: boolean; http2: boolean; timeout_ms?: number }, signal?: AbortSignal) =>
    call<FlowDetail>('POST', '/send', { timeout_ms: 30000, source: 'repeater', ...p }, signal),
  tabs: () => call<RepeaterTab[]>('GET', '/repeater/tabs'),
  setTabs: (t: RepeaterTab[], keepalive = false) => call<RepeaterTab[]>('PUT', '/repeater/tabs', t, undefined, keepalive),
  attacks: () => call<Attack[]>('GET', '/intruder/attacks'),
  startAttack: (s: AttackSpec) => call<Attack>('POST', '/intruder/attacks', s),
  attack: (id: number) => call<AttackDetail>('GET', `/intruder/attacks/${id}`),
  results: (id: number, after_n = 0, limit = 1000) =>
    call<{ attack: Attack; results: AttackResult[] }>('GET', `/intruder/attacks/${id}/results` + query({ after_n, limit })),
  attackAction: (id: number, action: 'pause' | 'resume' | 'stop') => call<Attack>('POST', `/intruder/attacks/${id}/${action}`, {}),
  /** Not in the contract yet: a Hermaion without it answers 404 or 405. */
  renameAttack: (id: number, name: string) => call<Attack>('PATCH', `/intruder/attacks/${id}`, { name }),
  deleteAttack: (id: number) => call<{ ok: boolean }>('DELETE', `/intruder/attacks/${id}`),
  startLab: () => call<LabPorts>('POST', '/lab/start'),
  launchBrowser: (url?: string) => call<{ ok: boolean; pid: number }>('POST', '/browser/launch', url ? { url } : {}),
  extensions: () => call<{ dir: string; extensions: Extension[] }>('GET', '/extensions'),
  setExtension: (name: string, enabled: boolean) => call<{ dir: string; extensions: Extension[] }>('PUT', `/extensions/${encodeURIComponent(name)}`, { enabled }),
  newExtension: (p: { name: string; language: 'javascript' | 'python'; idea: string }) => call<{ file: string }>('POST', '/extensions', p),
  settings: () => call<Settings>('GET', '/settings'),
  setSettings: (s: Settings) => call<Settings>('PUT', '/settings', s),
};
