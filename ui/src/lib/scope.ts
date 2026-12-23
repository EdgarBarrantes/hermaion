// Comparing and combining scopes. A rule is what its fields say: order and identity mean nothing.
import type { Scope, ScopeRule } from './types';

export type Kind = 'include' | 'exclude';
export type Entry = { kind: Kind; rule: ScopeRule };
export type Diff = { added: Entry[]; removed: Entry[] };

const KINDS: Kind[] = ['include', 'exclude'];
export const entryKey = ({ kind, rule: r }: Entry) => JSON.stringify([kind, r.enabled, r.scheme, r.host, r.port, r.path_prefix]);
export const copyScope = (s: Scope): Scope => ({ include: s.include.map((r) => ({ ...r })), exclude: s.exclude.map((r) => ({ ...r })) });
const entries = (s: Scope): Entry[] => KINDS.flatMap((kind) => s[kind].map((rule) => ({ kind, rule: { ...rule } })));

/** What `list` has beyond `other`, a rule that is there twice counted twice. */
function beyond(list: Entry[], other: Entry[]): Entry[] {
  const left = new Map<string, number>();
  for (const e of other) left.set(entryKey(e), (left.get(entryKey(e)) ?? 0) + 1);
  return list.filter((e) => {
    const n = left.get(entryKey(e)) ?? 0;
    if (n) left.set(entryKey(e), n - 1);
    return !n;
  });
}

export const diff = (from: Scope, to: Scope): Diff => ({ added: beyond(entries(to), entries(from)), removed: beyond(entries(from), entries(to)) });
export const isEmpty = (d: Diff) => !d.added.length && !d.removed.length;
export const sameScope = (a: Scope, b: Scope) => isEmpty(diff(a, b));

/** `scope` with a change made to it: one rule less for each removed, the added ones that are not there yet. */
export function apply(scope: Scope, change: Diff): Scope {
  const out = copyScope(scope);
  applyTo(out, change);
  return out;
}

/** The same in place, so the rules that stay are the same objects (and a field keeps the focus). */
export function applyTo(out: Scope, change: Diff) {
  for (const e of change.removed) {
    const at = out[e.kind].findIndex((rule) => entryKey({ kind: e.kind, rule }) === entryKey(e));
    if (at >= 0) out[e.kind].splice(at, 1);
  }
  for (const e of change.added) {
    if (!out[e.kind].some((rule) => entryKey({ kind: e.kind, rule }) === entryKey(e))) out[e.kind].push({ ...e.rule });
  }
}

export const reverse = (d: Diff): Diff => ({ added: d.removed, removed: d.added });

/** Two changes one after the other. What the second takes back is in neither list. */
export function compose(first: Diff, then: Diff): Diff {
  return {
    added: [...beyond(first.added, then.removed), ...beyond(then.added, first.removed)],
    removed: [...beyond(first.removed, then.added), ...beyond(then.removed, first.added)],
  };
}

/** A rule in words, for a notice. */
export function describe({ kind, rule: r }: Entry): string {
  const scheme = r.scheme === 'any' ? '' : r.scheme + '://';
  const path = r.path_prefix && !r.path_prefix.startsWith('/') ? '/' + r.path_prefix : r.path_prefix;
  const host = r.host || '(no host)';
  return `${kind} ${scheme}${host}${r.port === null ? '' : ':' + r.port}${path}${r.enabled ? '' : ' (off)'}`;
}

/** True when nothing can be in scope. */
export const emptyScope = (s: Scope) => !s.include.some((r) => r.enabled && r.host.trim());
