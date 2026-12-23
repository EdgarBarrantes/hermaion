export function size(n: number | null | undefined): string {
  if (n === null || n === undefined) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} kB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}

export function duration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return '';
  return ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(2)} s`;
}

const p = (n: number) => String(n).padStart(2, '0');
export function time(ts: number): string {
  const d = new Date(ts);
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

export const statusClass = (s: number | null | undefined) => (s ? `s${Math.floor(s / 100)}` : 's0');

export const passedNote = (n: number) => `${n.toLocaleString()} ${n === 1 ? 'message' : 'messages'} passed without being held because the queue was full`;

/** A flow's `error` that starts with `note: ` is no failure: the exchange completed. */
export const noteOf = (error: string | null | undefined) => (error?.startsWith('note: ') ? 'Note: ' + error.slice(6) : '');
export const failureOf = (error: string | null | undefined) => (error && !error.startsWith('note: ') ? error : '');

export const REUSED = 'Answered on a connection that had carried an earlier request';
export const RETRIED = 'Sent twice: a kept connection was dead, so the server may have seen this request twice';
