// CodeMirror setup shared by every message viewer and editor.
import { HighlightStyle, StreamLanguage, syntaxHighlighting, type StringStream } from '@codemirror/language';
import { EditorView, Decoration, ViewPlugin, MatchDecorator, type DecorationSet, type ViewUpdate } from '@codemirror/view';
import { tags as t } from '@lezer/highlight';

type S = { line: number; body: boolean; inTag: boolean };

function token(stream: StringStream, s: S): string | null {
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
  if (stream.match(/^<!--.*?(-->|$)/)) return 'comment';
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
    '.cm-marker': { backgroundColor: 'var(--hl-orange)', color: 'var(--text)', borderTop: '1px solid var(--out)', borderBottom: '1px solid var(--out)' },
    '.cm-specialChar': { color: 'var(--held)' },
  }),
];

/** Highlights §position§ pairs in the Intruder template. */
const matcher = new MatchDecorator({ regexp: /§[^§\n]*§/g, decoration: Decoration.mark({ class: 'cm-marker' }) });
export const markers = ViewPlugin.fromClass(
  class {
    set: DecorationSet;
    constructor(view: EditorView) {
      this.set = matcher.createDeco(view);
    }
    update(u: ViewUpdate) {
      this.set = matcher.updateDeco(u, this.set);
    }
  },
  { decorations: (v) => v.set },
);
