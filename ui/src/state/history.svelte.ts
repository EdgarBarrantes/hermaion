// The history table's data: loading in pages, live events, filtering and sorting.
import { api } from '../lib/api';
import { FlowStore, flowMatches, type SortKey } from '../lib/flowstore';
import type { Flow, FlowQuery, ServerEvent } from '../lib/types';
import { app, attempt, listen } from './app.svelte';

const PAGE = 1000;
export const store = new FlowStore();

export const hist = $state({
  version: 0,
  total: 0,
  loading: false,
  selected: null as number | null,
  /** Bumped when the selected flow changes on the server. */
  selectedRev: 0,
  marked: new Set<number>() as Set<number>,
  sortKey: 'id' as SortKey,
  sortDir: -1 as 1 | -1,
  query: { q: '', scope_only: false, source: '', method: '', status: '', host: '', mime: '', search_bodies: false } as Required<FlowQuery>,
});

/** Set by the table so new rows above the view do not move what you are reading. */
export const view = { anchor: 0, shift: (_rows: number) => {} };

let generation = 0;
let abort: AbortController | null = null;
/**
 * Flow events seen while a page is on its way. The reply may be older than they are, so
 * they are applied again on top of it.
 */
let during: Map<number, Flow> | null = null;
/** The list was asked for before the events socket was open, so events could slip past. */
let blind = false;

export async function reload() {
  const gen = ++generation;
  abort?.abort();
  abort = new AbortController();
  hist.loading = true;
  missing.clear();
  blind = app.connection !== 'open';
  // What came before this request is in its reply.
  during = new Map();
  try {
    const res = await api.flows({ ...$state.snapshot(hist.query), limit: PAGE }, abort.signal);
    if (gen !== generation) return;
    store.clear();
    store.upsert(res.flows);
    hist.total = res.total;
    hist.version++;
    applyFlows(during!);
  } catch (e) {
    if (gen === generation) attempt(Promise.reject(e));
  } finally {
    if (gen === generation) {
      hist.loading = false;
      during = null;
    }
  }
}

export async function loadMore(): Promise<boolean> {
  if (hist.loading || store.size === 0 || store.size >= hist.total) return false;
  const gen = generation;
  hist.loading = true;
  during = new Map();
  const res = await attempt(api.flows({ ...$state.snapshot(hist.query), limit: PAGE, before_id: store.minId }, abort?.signal));
  if (gen !== generation) return false;
  hist.loading = false;
  const seen: Map<number, Flow> = during!;
  during = null;
  if (!res) return false;
  if (res.flows.length === 0) hist.total = store.size;
  view.shift(store.upsert(res.flows, view.anchor));
  // Only the rows of this page: the others were applied as they arrived.
  applyFlows(new Map(res.flows.flatMap((f) => (seen.has(f.id) ? [[f.id, seen.get(f.id)!] as const] : []))));
  hist.version++;
  return res.flows.length > 0;
}

export async function loadAll() {
  while (await loadMore());
}

export function sortBy(key: SortKey) {
  const dir = hist.sortKey === key ? (-hist.sortDir as 1 | -1) : key === 'id' || key === 'resp_len' || key === 'duration_ms' || key === 'ts' ? -1 : 1;
  hist.sortKey = key;
  hist.sortDir = dir;
  store.setSort(key, dir);
  hist.version++;
}

// With a text search only the server knows whether a new flow matches.
const missing = new Set<number>();
let missingTimer: ReturnType<typeof setTimeout> | undefined;
function fetchMissing() {
  missingTimer ??= setTimeout(async () => {
    missingTimer = undefined;
    if (!missing.size) return;
    const gen = generation;
    const after = Math.min(...missing) - 1;
    missing.clear();
    const res = await attempt(api.flows({ ...$state.snapshot(hist.query), limit: PAGE, after_id: after }));
    if (!res || gen !== generation) return;
    const fresh = res.flows.filter((f) => !store.get(f.id)).length;
    hist.total += fresh;
    view.shift(store.upsert(res.flows, view.anchor));
    hist.version++;
  }, 700);
}

function onEvents(batch: ServerEvent[]) {
  const latest = new Map<number, Flow>();
  let again = false;
  for (const e of batch) {
    if (e.type === 'flows.cleared') {
      // Sent after any deletion, so what is left has to be asked for again.
      latest.clear();
      store.clear();
      missing.clear();
      hist.total = 0;
      hist.selected = null;
      hist.marked = new Set();
      hist.version++;
      again = true;
    } else if (e.type === 'flow.new' || e.type === 'flow.update') latest.set(e.flow.id, e.flow);
    else if (e.type === 'scope.changed') again = true;
  }
  if (again) reload();
  if (during) for (const [id, f] of latest) during.set(id, f);
  applyFlows(latest);
}

function applyFlows(latest: Map<number, Flow>) {
  const upsert: Flow[] = [];
  const drop: number[] = [];
  for (const f of latest.values()) {
    if (f.id === hist.selected) hist.selectedRev++;
    const known = !!store.get(f.id);
    if (hist.query.q) {
      if (known) upsert.push(f);
      else missing.add(f.id);
    } else if (flowMatches(f, hist.query)) {
      // Older flows outside the loaded pages arrive with their page.
      if (known) upsert.push(f);
      else if (store.size < hist.total ? f.id > store.minId : true) {
        upsert.push(f);
        hist.total++;
      }
    } else if (known) {
      drop.push(f.id);
      hist.total--;
    }
  }
  if (missing.size) fetchMissing();
  if (upsert.length) view.shift(store.upsert(upsert, view.anchor));
  if (drop.length) store.remove(drop);
  if (upsert.length || drop.length) hist.version++;
}

export function removeLocal(ids: number[]) {
  store.remove(ids);
  hist.total = Math.max(0, hist.total - ids.length);
  if (hist.selected !== null && ids.includes(hist.selected)) hist.selected = null;
  hist.marked = new Set();
  hist.version++;
}

listen({ events: onEvents, resync: reload, opened: () => blind && reload() });
