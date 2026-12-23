// The history table's data: loading in pages, live events, filtering and sorting.
import { api } from '../lib/api';
import { FlowStore, flowMatches, shownHere, type SortKey } from '../lib/flowstore';
import { parseHostFilter } from '../lib/hostfilter';
import type { Flow, FlowQuery, ServerEvent } from '../lib/types';
import { app, attempt, listen } from './app.svelte';

/**
 * Bounds. `page` is one request. At most `rows` flows (plus `slack` before the next trim)
 * are held: the ids in memory are one unbroken window, and what falls out of it is loaded
 * again when it is scrolled to.
 */
export const limits = { page: 1000, rows: 100_000, slack: 2000 };
/** Flow ids waiting to be looked up, or seen during one request, before a reload is simpler. */
const PENDING_MAX = 10_000;
export const store = new FlowStore();

export const hist = $state({
  version: 0,
  total: 0,
  loading: false,
  /** Newer flows than the ones held fell out of memory. */
  slid: false,
  /** Some matching flows are not held, so sorting does not cover everything. */
  more: false,
  /** The server sent flows that a filter it does not know should have left out: `total` counts them. */
  unnarrowed: false,
  selected: null as number | null,
  /** Bumped when the selected flow changes on the server. */
  selectedRev: 0,
  marked: new Set<number>() as Set<number>,
  sortKey: 'id' as SortKey,
  sortDir: -1 as 1 | -1,
  /** As typed. `host` may be `host:port` or a URL: see `params`. */
  query: { q: '', scope_only: false, source: '', method: '', status: '', host: '', mime: '', search_bodies: false, hide_source: '', hide_host: '' } as Required<Omit<FlowQuery, 'port'>>,
});

/** Set by the table so new rows above the view do not move what you are reading. */
export const view = { anchor: 0, shift: (_rows: number) => {} };

let generation = 0;
let abort: AbortController | null = null;
/** Every matching flow with floor <= id <= ceil is held. 0 and Infinity: nothing is missing. */
let floor = 0;
let ceil = Infinity;
/** The highest flow id heard of. */
let newest = 0;
/** The list was asked for before the events socket was open, so events could slip past. */
let blind = false;

/**
 * Flow events seen while a request is on its way. The reply may be older than they are, so
 * they are applied again on top of it.
 */
type Watch = { seen: Map<number, Flow>; lost: boolean };
const watchers = new Set<Watch>();
function watch(): Watch {
  const w = { seen: new Map<number, Flow>(), lost: false };
  watchers.add(w);
  return w;
}

/** The query as the server gets it. */
function params(): FlowQuery & { limit: number } {
  const q = $state.snapshot(hist.query);
  const { host, port } = parseHostFilter(q.host);
  return { ...q, host, port: port ?? undefined, limit: limits.page };
}
/** What of a reply is listed. */
function narrow(flows: Flow[], query: FlowQuery): Flow[] {
  const kept = flows.filter((f) => shownHere(f, query));
  if (kept.length < flows.length) hist.unnarrowed = true;
  return kept;
}
/** When most of a page was left out, the next one is fetched until there is something to read. */
function topUp() {
  if (hist.unnarrowed && floor && store.size < 100) void loadMore();
}
const bounds = () => (hist.more = floor !== 0 || ceil !== Infinity);
/** The query of the last list asked for, to tell a change of filters from a reload. */
let asked = '';
const filtering = () => Object.values(hist.query).some(Boolean);
const backoff = (failures: number) => Math.min(700 * 2 ** failures, 10_000);

function setCeil(id: number) {
  ceil = id;
  hist.slid = id !== Infinity;
  bounds();
}

/** Puts a reply's events back on top of it. Its total is older than they are: count again. */
function replay(w: Watch) {
  if (w.lost) return void reload();
  if (!w.seen.size) return;
  applyFlows(w.seen);
  recount();
}

/** Keeps the table under its bound by letting go of the far end from where it is growing. */
function trim(end: 'oldest' | 'newest') {
  if (store.size <= limits.rows + limits.slack) return;
  view.shift(-store.trim(limits.rows, end, view.anchor));
  if (end === 'oldest') floor = store.minId;
  else setCeil(store.maxId);
  bounds();
  hist.version++;
}

let retry: ReturnType<typeof setTimeout> | undefined;
let failures = 0;
export async function reload() {
  const gen = ++generation;
  abort?.abort();
  abort = new AbortController();
  clearTimeout(retry);
  hist.loading = true;
  missing.clear();
  watchers.clear();
  blind = app.connection !== 'open';
  // What came before this request is in its reply.
  const w = watch();
  const query = params();
  const refiltered = asked !== (asked = JSON.stringify(query));
  try {
    const res = await api.flows(query, abort.signal);
    if (gen !== generation) return;
    failures = 0;
    hist.unnarrowed = false;
    store.clear();
    store.upsert(narrow(res.flows, query));
    hist.total = res.total;
    hist.version++;
    floor = res.flows.length && res.flows.length < res.total ? res.flows[res.flows.length - 1].id : 0;
    setCeil(Infinity);
    newest = Math.max(newest, res.flows[0]?.id ?? 0);
    hist.loading = false;
    replay(w);
    // A flow the new filters left out must not stay in the detail pane.
    if (refiltered && hist.selected !== null && !store.get(hist.selected)) {
      hist.selected = null;
      hist.marked = new Set();
    }
    topUp();
  } catch (e) {
    if (gen !== generation) return;
    hist.loading = false;
    // The list would stay as it is (empty after a deletion), so it is asked for again.
    if (!failures) attempt(Promise.reject(e));
    retry = setTimeout(reload, backoff(failures++));
  } finally {
    watchers.delete(w);
  }
}

/** The next older page. False when there is none. */
export async function loadMore(): Promise<boolean> {
  if (hist.loading || !floor) return false;
  const gen = generation;
  hist.loading = true;
  const w = watch();
  const query = params();
  const res = await attempt(api.flows({ ...query, before_id: floor }, abort?.signal));
  watchers.delete(w);
  if (gen !== generation) return false;
  hist.loading = false;
  if (!res) return false;
  floor = res.flows.length < limits.page ? 0 : res.flows[res.flows.length - 1].id;
  hist.total = res.total;
  bounds();
  view.shift(store.upsert(narrow(res.flows, query), view.anchor));
  trim('newest');
  hist.version++;
  replay(w);
  topUp();
  return res.flows.length > 0;
}

/** The next newer flows, after older ones pushed them out of memory. */
export async function loadNewer(): Promise<boolean> {
  if (hist.loading || ceil === Infinity) return false;
  const gen = generation;
  hist.loading = true;
  const w = watch();
  let from = ceil;
  let span = limits.page;
  let rows: Flow[] = [];
  let total = hist.total;
  try {
    // A span of ids no wider than a page cannot be cut short. Empty spans are stepped over.
    for (;;) {
      const res = await api.flows({ ...params(), after_id: from, before_id: from + span + 1 }, abort?.signal);
      if (gen !== generation) return false;
      total = res.total;
      if (res.flows.length >= limits.page && span > limits.page) span = Math.max(limits.page, Math.floor(span / 2));
      else if (res.flows.length || from + span >= newest) {
        rows = res.flows;
        break;
      } else {
        from += span;
        span *= 2;
      }
    }
  } catch (e) {
    if (gen === generation) {
      hist.loading = false;
      attempt(Promise.reject(e));
    }
    return false;
  } finally {
    watchers.delete(w);
  }
  hist.loading = false;
  setCeil(from + span >= newest ? Infinity : from + span);
  hist.total = total;
  view.shift(store.upsert(narrow(rows, params()), view.anchor));
  trim('oldest');
  hist.version++;
  replay(w);
  return rows.length > 0;
}

export async function loadAll() {
  while (store.size < limits.rows && (await loadMore()));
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
let missingFailures = 0;
function fetchMissing() {
  missingTimer ??= setTimeout(lookUp, backoff(missingFailures));
}

async function lookUp() {
  missingTimer = undefined;
  const ids = [...missing].filter((id) => id >= floor && id <= ceil);
  missing.clear();
  if (!ids.length) return;
  const gen = generation;
  const w = watch();
  const after_id = ids.reduce((a, b) => Math.min(a, b)) - 1;
  let before_id = ids.reduce((a, b) => Math.max(a, b)) + 1;
  const rows: Flow[] = [];
  let total = 0;
  try {
    for (;;) {
      const res = await api.flows({ ...params(), after_id, before_id });
      if (gen !== generation) return;
      total = res.total;
      for (const f of res.flows) rows.push(f);
      if (res.flows.length < limits.page) break;
      before_id = res.flows[res.flows.length - 1].id;
    }
  } catch (e) {
    if (gen !== generation) return;
    // Still unknown, so still wanted.
    for (const id of ids) missing.add(id);
    if (!missingFailures++) attempt(Promise.reject(e));
    fetchMissing();
    return;
  } finally {
    watchers.delete(w);
  }
  missingFailures = 0;
  hist.total = total;
  view.shift(store.upsert(narrow(rows, params()).filter((f) => f.id >= floor && f.id <= ceil), view.anchor));
  trim('oldest');
  hist.version++;
  replay(w);
}

// The total is kept by hand between replies. Where that cannot be exact, the server is asked.
let countTimer: ReturnType<typeof setTimeout> | undefined;
let countSeq = 0;
let countFailures = 0;
function recount() {
  countTimer ??= setTimeout(async () => {
    countTimer = undefined;
    const gen = generation;
    const seq = ++countSeq;
    try {
      const res = await api.flows({ ...params(), limit: 1 });
      countFailures = 0;
      if (gen === generation && seq === countSeq) hist.total = res.total;
    } catch {
      countFailures++;
      recount();
    }
  }, backoff(countFailures));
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
      floor = 0;
      setCeil(Infinity);
      hist.unnarrowed = false;
      hist.total = 0;
      hist.selected = null;
      hist.marked = new Set();
      hist.version++;
      again = true;
    } else if (e.type === 'flow.new' || e.type === 'flow.update') latest.set(e.flow.id, e.flow);
    else if (e.type === 'scope.changed') again = true;
  }
  if (again) reload();
  for (const w of watchers) {
    for (const [id, f] of latest) {
      if (w.seen.size < PENDING_MAX || w.seen.has(id)) w.seen.set(id, f);
      else w.lost = true;
    }
  }
  applyFlows(latest);
}

function applyFlows(latest: Map<number, Flow>) {
  const upsert: Flow[] = [];
  const drop: number[] = [];
  const query = params();
  const search = !!query.q;
  let total = hist.total;
  // A reply's total may already include a flow whose event is still on its way, so any
  // change made here by hand is checked with the server afterwards.
  let unsure = false;
  for (const f of latest.values()) {
    if (f.id === hist.selected) hist.selectedRev++;
    newest = Math.max(newest, f.id);
    if (store.get(f.id)) {
      if (search ? shownHere(f, query) : flowMatches(f, query)) upsert.push(f);
      else {
        drop.push(f.id);
        total--;
        unsure = true;
      }
    } else if (f.id < floor || f.id > ceil) {
      // Not held: it arrives with its page. Whether the total has it cannot be told.
      if (filtering() || f.id > ceil) unsure = true;
    } else if (search) shownHere(f, query) && missing.add(f.id);
    else if (flowMatches(f, query)) {
      upsert.push(f);
      total++;
      unsure = true;
    }
  }
  hist.total = total;
  if (unsure) recount();
  if (missing.size > PENDING_MAX) return void reload();
  if (missing.size) fetchMissing();
  if (upsert.length) view.shift(store.upsert(upsert, view.anchor));
  if (drop.length) store.remove(drop);
  if (ceil === Infinity) trim('oldest');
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
