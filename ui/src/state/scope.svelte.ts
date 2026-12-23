// The one scope of this window: what the server has, what the panel shows, and what somebody
// else changed. Every read and write of it goes through here, one at a time, so that nothing
// is ever written over a change that was not seen.
import { api } from '../lib/api';
import { apply, applyTo, compose, copyScope, diff, isEmpty, reverse, sameScope, type Diff } from '../lib/scope';
import type { Scope, ServerEvent } from '../lib/types';
import { attempt, listen, toast } from './app.svelte';

const empty = (): Scope => ({ include: [], exclude: [] });
type Origin = 'ui' | 'mcp' | undefined;

export const sc = $state({
  /** As last read from the server; null until then. */
  server: null as Scope | null,
  /** What the panel shows and edits. */
  draft: empty(),
  /** The server's scope that the draft was made from. */
  base: empty(),
  /** Changes that arrived while the panel had edits of its own, and were put together with them. */
  merged: null as Diff | null,
  /** Changes that did not come from this window, until dismissed. */
  foreign: null as (Diff & { origin: Origin | 'mixed' }) | null,
});

export const dirty = () => !sameScope(sc.draft, sc.base);

let queue: Promise<unknown> = Promise.resolve();
function serial<T>(work: () => Promise<T>): Promise<T> {
  const done = queue.then(work);
  queue = done.catch(() => {});
  return done;
}

/** The server has `next`: the panel follows it, keeping what was not saved yet. */
function take(next: Scope) {
  sc.server = next;
  if (!dirty()) {
    if (JSON.stringify(sc.draft) !== JSON.stringify(next)) sc.draft = copyScope(next);
    sc.base = copyScope(next);
    sc.merged = null;
    return;
  }
  const change = diff($state.snapshot(sc.base), next);
  if (isEmpty(change)) return;
  applyTo(sc.draft, change);
  sc.base = copyScope(next);
  sc.merged = dirty() ? compose(sc.merged ?? { added: [], removed: [] }, change) : null;
}

/** Reads the scope. What differs from what was known was done elsewhere, and is announced. */
async function read(origin?: Origin, previous?: Scope): Promise<Scope> {
  const next = await api.scope();
  const known = $state.snapshot(sc.server) ?? previous;
  const change = known && diff(known, next);
  if (change && !isEmpty(change)) {
    const before = sc.foreign;
    const all = before ? compose($state.snapshot(before), change) : change;
    sc.foreign = { ...all, origin: before && before.origin !== origin ? 'mixed' : origin };
  } else if (origin === 'mcp' && sc.foreign && !sc.foreign.origin) {
    // Seen before its event said whose it was.
    sc.foreign.origin = origin;
  }
  take(next);
  return next;
}

async function write(next: Scope) {
  const saved = await api.setScope(next);
  sc.server = saved;
  return saved;
}

export const loadScope = () => serial(() => attempt(read()));

/** A change made by a button elsewhere in the window: `change` gets the scope as it is now. */
export function editScope(change: (s: Scope) => void): Promise<boolean> {
  return serial(async () => {
    const done = await attempt(
      (async () => {
        const next = copyScope(await read());
        change(next);
        take(await write(next));
        return true;
      })(),
    );
    return !!done;
  });
}

/** Saves the panel, unless the scope changed under it: then the two are shown together first. */
export function saveScope(): Promise<void> {
  return serial(async () => {
    await attempt(
      (async () => {
        const base = $state.snapshot(sc.base);
        if (!sameScope(await read(), base)) return toast('The scope changed meanwhile. Check the rules, then save again.', true);
        const saved = await write($state.snapshot(sc.draft));
        sc.draft = copyScope(saved);
        sc.base = copyScope(saved);
        sc.merged = null;
        toast('Scope saved');
      })(),
    );
  });
}

export function discardScope() {
  sc.draft = copyScope($state.snapshot(sc.server ?? sc.base));
  sc.base = copyScope($state.snapshot(sc.draft));
  sc.merged = null;
}

/** Takes the announced changes back, and only them. */
export function undoForeign() {
  return serial(async () => {
    await attempt(
      (async () => {
        const now = await read();
        const foreign = sc.foreign;
        if (!foreign) return;
        take(await write(apply(now, reverse($state.snapshot(foreign)))));
        sc.foreign = null;
        toast('Scope restored');
      })(),
    );
  });
}

export const dismissForeign = () => (sc.foreign = null);

listen({
  events: (batch: ServerEvent[]) => {
    for (const e of batch) if (e.type === 'scope.changed') serial(() => attempt(read(e.origin, e.previous)));
  },
  resync: loadScope,
  opened: loadScope,
});
