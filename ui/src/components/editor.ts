// CodeMirror setup shared by every message viewer and editor.
import { HighlightStyle, StreamLanguage, syntaxHighlighting, type StringStream } from '@codemirror/language';
import { EditorView } from '@codemirror/view';
import { tags as t } from '@lezer/highlight';

type S = { line: number; body: boolean; inTag: boolean };

/**
 * Longer lines are left plain. Several patterns below scan to the end of the line from each
 * position, which is quadratic and freezes the page on hostile input.
 */
const LONG_LINE = 2000;

function token(stream: StringStream, s: S): string | null {
  if (stream.string.length > LONG_LINE) {
    if (!s.body && stream.sol()) s.line++;
    stream.skipToEnd();
    return null;
  }
  // The CR of a CRLF is part of the line text, so a blank line can be a single CR.
  if (stream.sol() && stream.string === '\r') {
    s.body = true;
    stream.next();
    return null;
  }
  if (!s.body) {
    if (stream.sol() && s.line++ === 0) {
      stream.match(/^\S*/);
      return /^HTTP\//.test(stream.current()) ? 'typeName' : 'keyword';
    }
    if (s.line === 1) {
      if (stream.match(/^\s+/)) return null;
      if (stream.match(/^\d{3}\b.*/)) return 'number';
      if (stream.match(/^HTTP\/[\d.]+/)) return 'comment';
      stream.match(/^\S+/);
      return 'link';
    }
    if (stream.sol() && stream.match(/^:?[^:\s]+(?=:)/)) return 'propertyName';
    stream.skipToEnd();
    return null;
  }
  if (stream.eatSpace()) return null;
  if (s.inTag) {
    if (stream.match(/^\/?>/)) {
      s.inTag = false;
      return 'tagName';
    }
    if (stream.match(/^"[^"]*"?|^'[^']*'?/)) return 'string';
    if (stream.match(/^[^\s=>\/"']+/)) return 'attributeName';
    stream.next();
    return null;
  }
  if (stream.match(/^<!--[^]*?(-->|$)/)) return 'comment';
  if (stream.match(/^<\/?[A-Za-z!?][\w:-]*/)) {
    s.inTag = true;
    return 'tagName';
  }
  if (stream.match(/^"(?:[^"\\]|\\.)*"(?=\s*:)/)) return 'propertyName';
  if (stream.match(/^"(?:[^"\\]|\\.)*"|^'(?:[^'\\]|\\.)*'/)) return 'string';
  if (stream.match(/^-?\d+(\.\d+)?([eE][+-]?\d+)?\b/)) return 'number';
  if (stream.match(/^(true|false|null|undefined|function|const|let|var|return|if|else|for|async|await|new)\b/)) return 'keyword';
  if (stream.match(/^[\w$-]+(?==)/)) return 'propertyName';
  if (stream.match(/^[\w$]+/)) return null;
  stream.next();
  return null;
}

const language = (body: boolean) =>
  StreamLanguage.define<S>({
    startState: () => ({ line: 0, body, inTag: false }),
    blankLine: (s) => {
      s.body = true;
    },
    token,
  });

export const httpLanguage = language(false);
/** For text with no head, such as a WebSocket frame. */
export const bodyLanguage = language(true);

const style = HighlightStyle.define([
  { tag: t.keyword, color: 'var(--out)', fontWeight: '700' },
  { tag: t.typeName, color: 'var(--in)', fontWeight: '700' },
  { tag: t.propertyName, color: 'var(--focus)' },
  { tag: t.string, color: 'var(--ok)' },
  { tag: t.number, color: 'var(--warn)' },
  { tag: t.tagName, color: 'var(--in)' },
  { tag: t.attributeName, color: 'var(--out)' },
  { tag: t.comment, color: 'var(--dim)' },
  { tag: t.link, color: 'var(--text)', fontWeight: '700' },
]);

export const theme = [
  syntaxHighlighting(style),
  EditorView.theme({
    '&': { height: '100%', fontSize: '12px', backgroundColor: 'var(--bg)', color: 'var(--text)' },
    '&.cm-focused': { outline: 'none' },
    '.cm-scroller': { fontFamily: 'var(--mono)', lineHeight: '1.5' },
    '.cm-content': { caretColor: 'var(--text)' },
    '.cm-cursor': { borderLeftColor: 'var(--text)' },
    '.cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground': { backgroundColor: 'var(--select)' },
    '.cm-gutters': { backgroundColor: 'var(--bg)', color: 'var(--dim)', border: 'none', opacity: '0.7' },
    '.cm-panels': { backgroundColor: 'var(--panel)', color: 'var(--text)', borderColor: 'var(--line)' },
    '.cm-panel.cm-search input, .cm-panel.cm-search button': { backgroundColor: 'var(--bg)', backgroundImage: 'none', color: 'var(--text)', border: '1px solid var(--line)' },
    '.cm-searchMatch': { backgroundColor: 'var(--hl-yellow)' },
    '.cm-searchMatch-selected': { backgroundColor: 'var(--hl-orange)', outline: '1px solid var(--out)' },
    '.cm-position': { backgroundColor: 'var(--hl-orange)', borderTop: '1px solid var(--out)', borderBottom: '1px solid var(--out)', padding: '1px 0' },
    // The two ends are bars with a lip, so two positions that touch still read as two.
    '.cm-position-edge': { display: 'inline-block', position: 'relative', width: '3px', height: '1.35em', verticalAlign: 'text-bottom', backgroundColor: 'var(--out)' },
    '.cm-position-open': { borderRadius: '3px 0 0 3px' },
    '.cm-position-close': { borderRadius: '0 3px 3px 0' },
    '.cm-position-empty': { width: '5px', borderRadius: '3px', backgroundColor: 'transparent', border: '1px solid var(--out)' },
    // The number of the position, which is also the number of its payload set.
    '.cm-position-edge[data-n]::before': { content: 'attr(data-n)', position: 'absolute', bottom: '100%', left: '0', marginBottom: '-4px', font: '700 8px var(--ui)', lineHeight: '8px', color: 'var(--out)', pointerEvents: 'none' },
    '.cm-specialChar': { color: 'var(--held)' },
    '.cm-wire': { font: '9px var(--ui)', fontWeight: '700', padding: '0 2px', margin: '0 1px', borderRadius: '3px', verticalAlign: '1px', border: '1px solid currentColor', color: 'var(--held)' },
    '.cm-wire-quiet': { color: 'var(--dim)', opacity: '0.6' },
  }),
];
