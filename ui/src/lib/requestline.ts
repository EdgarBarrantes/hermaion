// Bytes in a request line that a server is likely to refuse or to read differently: a space
// inside the target, a control character, anything that is not ASCII. They are only pointed
// out. Changing them is the user's choice.
import { encodeWire } from './bytes';

export type LineProblem = {
  /** The line as it is, to remember that it was sent knowingly. */
  line: string;
  message: string;
  /** Replacements that percent-encode the bad bytes of the target, in text offsets, in order. */
  changes: { from: number; to: number; text: string }[];
};

const percent = (ch: string) => [...encodeWire(ch)].map((b) => '%' + b.toString(16).toUpperCase().padStart(2, '0')).join('');

export function requestLineProblem(text: string): LineProblem | null {
  const lf = text.indexOf('\n');
  let line = lf < 0 ? text : text.slice(0, lf);
  if (line.endsWith('\r')) line = line.slice(0, -1);
  const first = line.indexOf(' ');
  // The target is what stands between the method and the version, when there is one.
  const version = / HTTP\/\d(\.\d)?$/.exec(line);
  const start = first < 0 ? line.length : first + 1;
  const end = Math.max(start, version ? version.index : line.length);

  const found = new Set<'space' | 'control' | 'ascii'>();
  const changes: LineProblem['changes'] = [];
  let at = 0;
  for (const ch of line) {
    const code = ch.codePointAt(0)!;
    const inTarget = at >= start && at < end;
    const kind = code > 0x7f ? 'ascii' : code < 0x20 || code === 0x7f ? 'control' : code === 0x20 && inTarget ? 'space' : null;
    if (kind) {
      found.add(kind);
      if (inTarget) changes.push({ from: at, to: at + ch.length, text: percent(ch) });
    }
    at += ch.length;
  }
  if (!found.size) return null;
  const what = [found.has('space') && 'a raw space', found.has('control') && 'a control character', found.has('ascii') && 'a byte that is not ASCII'].filter(Boolean).join(' and ');
  const why = found.has('space') ? 'a server cuts the line at spaces' : 'servers only expect plain printable characters there';
  return { line, message: `The request line has ${what}: ${why}, so the server may refuse it or read a different address than you meant.`, changes };
}

/** The text with the changes made. */
export function applyChanges(text: string, changes: LineProblem['changes']): string {
  let out = '';
  let from = 0;
  for (const c of changes) {
    out += text.slice(from, c.from) + c.text;
    from = c.to;
  }
  return out + text.slice(from);
}
