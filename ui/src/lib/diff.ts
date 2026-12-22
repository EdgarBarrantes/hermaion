// Myers diff over lines or words, with a cap so two unrelated large texts cannot hang the page.
export type DiffOp = { type: 'same' | 'add' | 'del'; text: string };

export function diffTokens(a: string[], b: string[], maxEdits = 4000): DiffOp[] {
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const same = (t: string): DiffOp => ({ type: 'same', text: t });
  const middle = myers(a.slice(start, endA), b.slice(start, endB), maxEdits);
  return [...a.slice(0, start).map(same), ...middle, ...a.slice(endA).map(same)];
}

function myers(a: string[], b: string[], maxEdits: number): DiffOp[] {
  const n = a.length;
  const m = b.length;
  const max = Math.min(n + m, maxEdits);
  const v = new Int32Array(2 * max + 3);
  const mid = max + 1;
  // trace[d] keeps only the d + 1 diagonals that step reached, not the whole array.
  const trace: Int32Array[] = [];
  for (let d = 0; d <= max; d++) {
    const reached = new Int32Array(d + 1);
    trace.push(reached);
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v[mid + k - 1] < v[mid + k + 1]) ? v[mid + k + 1] : v[mid + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x++;
        y++;
      }
      v[mid + k] = x;
      reached[(k + d) >> 1] = x;
      if (x >= n && y >= m) return backtrack(a, b, trace, d);
    }
  }
  return [...a.map((text): DiffOp => ({ type: 'del', text })), ...b.map((text): DiffOp => ({ type: 'add', text }))];
}

function backtrack(a: string[], b: string[], trace: Int32Array[], last: number): DiffOp[] {
  const ops: DiffOp[] = [];
  let x = a.length;
  let y = b.length;
  for (let d = last; d >= 0 && (x > 0 || y > 0); d--) {
    const k = x - y;
    const at = (diagonal: number) => trace[d - 1][(diagonal + d - 1) >> 1];
    const pk = d === 0 ? 0 : k === -d || (k !== d && at(k - 1) < at(k + 1)) ? k + 1 : k - 1;
    const px = d === 0 ? 0 : at(pk);
    const py = d === 0 ? 0 : px - pk;
    while (x > px && y > py) {
      ops.push({ type: 'same', text: a[--x] });
      y--;
    }
    if (d === 0) break;
    if (x === px) ops.push({ type: 'add', text: b[--y] });
    else ops.push({ type: 'del', text: a[--x] });
  }
  return ops.reverse();
}

/** Larger texts are not compared: splitting and listing them would use too much memory. */
export const DIFF_MAX = 2 * 1024 * 1024;

export const diffLines = (a: string, b: string) => diffTokens(a.split('\n'), b.split('\n'));
export const diffWords = (a: string, b: string) => diffTokens(a.split(/(\s+|[^\w\s])/).filter(Boolean), b.split(/(\s+|[^\w\s])/).filter(Boolean));

export type Compared = { a: string; b: string; by: 'lines' | 'words'; ops: DiffOp[]; note: string };

/** What the Comparer says about these texts. `done` is the last finished comparison. */
export function diffLabel(now: Pick<Compared, 'a' | 'b' | 'by'>, done: Compared | null): string {
  if (!now.a && !now.b) return '';
  if (!done || done.a !== now.a || done.b !== now.b || done.by !== now.by) return 'Comparing';
  if (done.note) return '';
  const changes = done.ops.filter((d) => d.type !== 'same').length;
  return changes ? `${changes} differences` : 'Identical';
}
