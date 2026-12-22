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
  const v = new Map<number, number>([[1, 0]]);
  const trace: Map<number, number>[] = [];
  for (let d = 0; d <= max; d++) {
    trace.push(new Map(v));
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v.get(k - 1)! < v.get(k + 1)!) ? v.get(k + 1)! : v.get(k - 1)! + 1;
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x++;
        y++;
      }
      v.set(k, x);
      if (x >= n && y >= m) return backtrack(a, b, trace);
    }
  }
  return [...a.map((text): DiffOp => ({ type: 'del', text })), ...b.map((text): DiffOp => ({ type: 'add', text }))];
}

function backtrack(a: string[], b: string[], trace: Map<number, number>[]): DiffOp[] {
  const ops: DiffOp[] = [];
  let x = a.length;
  let y = b.length;
  for (let d = trace.length - 1; d >= 0 && (x > 0 || y > 0); d--) {
    const v = trace[d];
    const k = x - y;
    const pk = k === -d || (k !== d && v.get(k - 1)! < v.get(k + 1)!) ? k + 1 : k - 1;
    const px = d === 0 ? 0 : v.get(pk)!;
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

export const diffLines = (a: string, b: string) => diffTokens(a.split('\n'), b.split('\n'));
export const diffWords = (a: string, b: string) => diffTokens(a.split(/(\s+|[^\w\s])/).filter(Boolean), b.split(/(\s+|[^\w\s])/).filter(Boolean));
