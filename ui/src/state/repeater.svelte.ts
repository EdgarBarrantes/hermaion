import { api } from '../lib/api';
import { b64ToBytes, bytesToB64, utf8 } from '../lib/bytes';
import { authority, copyToSend, messageBytes, removeHeader, wasDecoded } from '../lib/http';
import type { FlowDetail, RepeaterTab, Target } from '../lib/types';
import { attempt, go, toast } from './app.svelte';

export type TabUi = { updateLength: boolean; http2: boolean; at: number };

export const rep = $state({
  tabs: [] as RepeaterTab[],
  active: 0,
  loaded: false,
  /** Which send of its history each tab shows. */
  at: {} as Record<number, number>,
  sending: {} as Record<number, AbortController>,
  errors: {} as Record<number, string>,
  /** Bumped when a tab's bytes are replaced from outside the editor. */
  rev: 0,
});

/**
 * The switches are part of the tab, which the project stores: a tab set to go out as
 * written stays that way. `at` is only where you are looking.
 */
export function tabUi(tab: RepeaterTab): TabUi {
  return { updateLength: tab.update_length ?? true, http2: tab.http2 ?? false, at: rep.at[tab.id] ?? tab.history.length - 1 };
}
export function setUi(tab: RepeaterTab, patch: Partial<TabUi>) {
  if (patch.at !== undefined) rep.at[tab.id] = patch.at;
  if (patch.updateLength === undefined && patch.http2 === undefined) return;
  if (patch.updateLength !== undefined) tab.update_length = patch.updateLength;
  if (patch.http2 !== undefined) tab.http2 = patch.http2;
  save();
}

/** Set while switches kept by an earlier version in this browser are not yet on the server. */
let unmigrated = false;
/** Earlier versions kept the switches in this browser. Moves them into the tabs, once. */
function migrate() {
  const stored = localStorage.getItem('hermaion.repeater');
  if (stored === null) return;
  let old: Record<number, Partial<TabUi>> = {};
  try {
    old = JSON.parse(stored) ?? {};
  } catch {
    // Unreadable: nothing to carry over.
  }
  for (const t of rep.tabs) {
    t.update_length ??= old[t.id]?.updateLength ?? true;
    t.http2 ??= old[t.id]?.http2 ?? false;
  }
  unmigrated = true;
  save();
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
    if (tabs.length) migrate();
  })();
  return loading;
}

let timer: ReturnType<typeof setTimeout> | undefined;
let putting = false;
let dirty = false;
/** One save at a time: of two in flight the older list could land last. */
async function put() {
  if (putting) {
    dirty = true;
    return;
  }
  putting = true;
  do {
    dirty = false;
    if ((await attempt(api.setTabs($state.snapshot(rep.tabs)))) && unmigrated) {
      localStorage.removeItem('hermaion.repeater');
      unmigrated = false;
    }
  } while (dirty);
  putting = false;
}
export function save() {
  clearTimeout(timer);
  timer = setTimeout(() => {
    timer = undefined;
    put();
  }, 400);
}
addEventListener('pagehide', () => {
  if ((timer === undefined && !dirty) || !rep.loaded) return;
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
    raw_b64: init?.raw_b64 ?? bytesToB64(utf8(`GET / HTTP/1.1\r\nHost: ${authority(target)}\r\nUser-Agent: Hermaion\r\n\r\n`)),
    history: init?.history ?? [],
    update_length: init?.update_length ?? true,
    http2,
  };
  delete rep.at[id];
  rep.tabs.push(tab);
  rep.active = id;
  save();
}

export function closeTab(id: number) {
  const i = rep.tabs.findIndex((t) => t.id === id);
  if (i < 0) return;
  rep.sending[id]?.abort();
  rep.tabs.splice(i, 1);
  delete rep.at[id];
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
    { target: { scheme: d.scheme, host: d.host, port: d.port }, raw_b64: bytesToB64(copyToSend(d.source, requestForEditing(d))), name: `${d.method} ${d.path.split('?')[0]}`.slice(0, 28), history: [] },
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
