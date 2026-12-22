import { decodeText } from './bytes';
import { flowUrl, parseHead, parseRequestLine, splitMessage } from './http';

/** POSIX single quoting; switches to $'...' when the text has control characters. */
export function shellQuote(s: string): string {
  if (/[\x00-\x08\x0b-\x1f\x7f]/.test(s)) {
    return `$'${s.replace(/[\\']/g, '\\$&').replace(/\r/g, '\\r').replace(/\n/g, '\\n').replace(/[\x00-\x1f\x7f]/g, (c) => '\\x' + c.charCodeAt(0).toString(16).padStart(2, '0'))}'`;
  }
  return `'${s.replace(/'/g, `'\\''`)}'`;
}

const bytesLiteral = (b: Uint8Array) =>
  Array.from(b, (c) => '\\x' + c.toString(16).padStart(2, '0')).join('');

/** The Host header curl would write itself, or null when the URL cannot be parsed. */
function urlHost(target: { scheme: string; host: string; port: number }): string | null {
  try {
    return new URL(flowUrl({ ...target, path: '/' })).host;
  } catch {
    return null;
  }
}

export function toCurl(raw: Uint8Array, target: { scheme: string; host: string; port: number }): string {
  const { head, body } = splitMessage(raw);
  const { startLine, headers } = parseHead(decodeText(head).text);
  const { method, path, version } = parseRequestLine(startLine);
  // -g: curl would otherwise expand {a,b} and [1-9] in the URL into many requests.
  const parts = ['curl', '-g', '-i', '-k', '--path-as-is'];
  if (version === 'HTTP/2') parts.push('--http2');
  if (method === 'HEAD') parts.push('--head');
  else if (!(method === 'GET' && body.length === 0) && !(method === 'POST' && body.length > 0)) {
    parts.push('-X', shellQuote(method));
  }
  parts.push(shellQuote(flowUrl({ ...target, path })));
  for (const [name, value] of headers) {
    const n = name.toLowerCase();
    // curl writes these itself.
    if (n === 'content-length' || n.startsWith(':')) continue;
    if (n === 'host' && value === urlHost(target)) continue;
    parts.push('-H', shellQuote(value === '' ? `${name};` : `${name}: ${value}`));
  }
  let prefix = '';
  if (body.length > 0) {
    // curl invents a form Content-Type for a body that has none.
    if (!headers.some(([n]) => n.toLowerCase() === 'content-type')) parts.push('-H', shellQuote('Content-Type:'));
    const { text, encoding } = decodeText(body);
    if (encoding === 'utf-8' && !text.includes('\0')) parts.push('--data-raw', shellQuote(text));
    else {
      prefix = `printf '${bytesLiteral(body)}' | `;
      parts.push('--data-binary', '@-');
    }
  }
  return prefix + parts.join(' ');
}
