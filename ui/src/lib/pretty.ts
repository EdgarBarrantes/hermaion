// Re-indenting only: values are copied as written, so big numbers and duplicate keys survive.
export function prettyJson(src: string): string | null {
  try {
    JSON.parse(src);
  } catch {
    return null;
  }
  const out: string[] = [];
  let depth = 0;
  const nl = () => out.push('\n' + '  '.repeat(Math.min(depth, 60)));
  const token = /"(?:[^"\\]|\\[^])*"|[{}[\],:]|[^\s{}[\],:"]+/g;
  let prev = '';
  for (let m = token.exec(src); m; m = token.exec(src)) {
    const t = m[0];
    if (t === '}' || t === ']') {
      depth--;
      if (prev !== '{' && prev !== '[') nl();
      out.push(t);
    } else {
      if (prev === '{' || prev === '[') nl();
      out.push(t);
      if (t === '{' || t === '[') depth++;
      else if (t === ',') nl();
      else if (t === ':') out.push(' ');
    }
    prev = t;
  }
  return out.join('');
}

const VOID = new Set(['area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr']);

export function prettyMarkup(src: string): string {
  const token = /<!--[^]*?-->|<(script|style|pre|textarea)\b[^>]*>[^]*?<\/\1\s*>|<[^>]*>|[^<]+|</gi;
  const out: string[] = [];
  let depth = 0;
  for (let m = token.exec(src); m; m = token.exec(src)) {
    const t = m[0].trim();
    if (!t) continue;
    if (t.startsWith('</')) depth = Math.max(0, depth - 1);
    out.push('  '.repeat(Math.min(depth, 40)) + t);
    const tag = /^<([a-zA-Z][\w:-]*)/.exec(t);
    if (tag && !m[1] && !t.endsWith('/>') && !VOID.has(tag[1].toLowerCase())) depth++;
  }
  return out.join('\n');
}

export function prettyForm(src: string): string {
  return src.split('&').join('\n&');
}

/** Break very long lines so the viewer stays responsive on minified bodies. */
export function wrapLongLines(s: string, max = 4000): string {
  if (!new RegExp(`[^\\n]{${max + 1}}`).test(s)) return s;
  return s.split('\n').map((line) => {
    if (line.length <= max) return line;
    const parts: string[] = [];
    for (let i = 0; i < line.length; i += max) parts.push(line.slice(i, i + max));
    return parts.join('\n');
  }).join('\n');
}
