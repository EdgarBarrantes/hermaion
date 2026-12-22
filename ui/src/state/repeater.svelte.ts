import { api } from '../lib/api';
import { b64ToBytes, bytesToB64, utf8 } from '../lib/bytes';
import { authority, messageBytes, removeHeader, wasDecoded } from '../lib/http';
import type { FlowDetail, RepeaterTab, Target } from '../lib/types';
import { attempt, go, toast } from './app.svelte';

export type TabUi = { updateLength: boolean; http2: boolean; at: number };

export const rep = $state({
  tabs: [] as RepeaterTab[],
  active: 0,
  loaded: false,
  ui: {} as Record<number, TabUi>,
  sending: {} as Record<number, AbortController>,
  errors: {} as Record<number, string>,
  /** Bumped when a tab's bytes are replaced from outside the editor. */
  rev: 0,
});

const savedUi: Record<number, Partial<TabUi>> = JSON.parse(localStorage.getItem('hermes.repeater') ?? '{}');

export function tabUi(tab: RepeaterTab): TabUi {
  return (rep.ui[tab.id] ?? { updateLength: savedUi[tab.id]?.updateLength ?? true, http2: savedUi[tab.id]?.http2 ?? false, at: tab.history.length - 1 });
}
export function setUi(tab: RepeaterTab, patch: Partial<TabUi>) {
  rep.ui[tab.id] = { ...tabUi(tab), ...patch };
  localStorage.setItem('hermes.repeater', JSON.stringify(Object.fromEntries(Object.entries(rep.ui).map(([k, v]) => [k, { updateLength: v.updateLength, http2: v.http2 }]))));
}

let loading: Promise<void> | null = null;
export function loadTabs(): Promise<void> {
  loading ??= (async () => {
    const tabs = await attempt(api.tabs());
    if (!tabs) {
      loading = null;
      return;
    }
    rep.tabs = tabs;
    rep.active = tabs[0]?.id ?? 0;
    rep.loaded = true;
  })();
  return loading;
}

let timer: ReturnType<typeof setTimeout> | undefined;
export function save() {
  clearTimeout(timer);
  timer = setTimeout(() => {
    timer = undefined;
    attempt(api.setTabs($state.snapshot(rep.tabs)));
  }, 400);
}
addEventListener('pagehide', () => {
  if (timer === undefined || !rep.loaded) return;
  clearTimeout(timer);
  timer = undefined;
  attempt(api.setTabs($state.snapshot(rep.tabs), true));
});

const nextId = () => Math.max(0, ...rep.tabs.map((t) => t.id)) + 1;

export async function newTab(init?: Partial<RepeaterTab>, http2 = false) {
  await loadTabs();
  if (!rep.loaded) return;
  const id = nextId();
  const target: Target = init?.target ?? { scheme: 'https', host: 'target.lab', port: 443 };
  const tab: RepeaterTab = {
    id,
    name: init?.name ?? `Request ${id}`,
    target,
    raw_b64: init?.raw_b64 ?? bytesToB64(utf8(`GET / HTTP/1.1\r\nHost: ${authority(target)}\r\nUser-Agent: Hermes\r\n\r\n`)),
    history: init?.history ?? [],
  };
  delete savedUi[id];
  rep.ui[id] = { updateLength: true, http2, at: tab.history.length - 1 };
  rep.tabs.push(tab);
  rep.active = id;
  save();
}

export function closeTab(id: number) {
  const i = rep.tabs.findIndex((t) => t.id === id);
  if (i < 0) return;
  rep.sending[id]?.abort();
  rep.tabs.splice(i, 1);
  delete rep.ui[id];
  if (rep.active === id) rep.active = rep.tabs[Math.min(i, rep.tabs.length - 1)]?.id ?? 0;
  save();
}

/** Request bytes of a captured flow, ready to edit and resend. */
export function requestForEditing(d: FlowDetail): Uint8Array {
  const { raw } = messageBytes(d.request);
  if (d.request.truncated) toast('This request body was truncated when stored. The copy is incomplete.', true);
  // The body arrives decompressed, so the encoding header would no longer be true.
  return wasDecoded(d.request) ? removeHeader(raw, 'content-encoding') : raw;
}

export async function sendToRepeater(flowId: number) {
  const d = await attempt(api.flow(flowId));
  if (!d) return;
  await newTab(
    { target: { scheme: d.scheme, host: d.host, port: d.port }, raw_b64: bytesToB64(requestForEditing(d)), name: `${d.method} ${d.path.split('?')[0]}`.slice(0, 28), history: [] },
    d.http_version === '2',
  );
  go('repeater');
}

export async function send(tab: RepeaterTab) {
  if (rep.sending[tab.id]) return;
  const ui = tabUi(tab);
  const ctl = new AbortController();
  rep.sending[tab.id] = ctl;
  delete rep.errors[tab.id];
  const id = tab.id;
  try {
    const d = await api.send({ target: $state.snapshot(tab.target), raw_b64: bytesToB64(b64ToBytes(tab.raw_b64)), update_content_length: ui.updateLength, http2: ui.http2 }, ctl.signal);
    const t = rep.tabs.find((x) => x.id === id);
    if (t) {
      t.history = [...t.history, d.id].slice(-100);
      setUi(t, { at: t.history.length - 1 });
      save();
    }
  } catch (e) {
    rep.errors[id] = ctl.signal.aborted ? 'Cancelled.' : e instanceof Error ? e.message : String(e);
  } finally {
    delete rep.sending[id];
  }
}
