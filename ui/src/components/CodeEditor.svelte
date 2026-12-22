<script lang="ts">
  import { untrack } from 'svelte';
  import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
  import { openSearchPanel, search, searchKeymap } from '@codemirror/search';
  import { EditorState, Prec } from '@codemirror/state';
  import { EditorView, drawSelection, highlightSpecialChars, keymap, lineNumbers } from '@codemirror/view';
  import { bodyLanguage, httpLanguage, markers, theme } from './editor';

  let { value, readonly = false, wrap = true, marks = false, bodyOnly = false, onchange, onsubmit, label }: {
    value: string;
    readonly?: boolean;
    wrap?: boolean;
    marks?: boolean;
    bodyOnly?: boolean;
    onchange?: (v: string) => void;
    onsubmit?: () => void;
    label: string;
  } = $props();

  let host: HTMLDivElement;
  let view: EditorView | undefined;
  let applying = false;

  function make(doc: string) {
    return EditorState.create({
      doc,
      extensions: [
        Prec.highest(keymap.of([{ key: 'Mod-Enter', run: () => (onsubmit?.(), !!onsubmit) }])),
        lineNumbers(),
        highlightSpecialChars(),
        drawSelection(),
        history(),
        search({ top: true }),
        keymap.of([...searchKeymap, ...defaultKeymap, ...historyKeymap]),
        bodyOnly ? bodyLanguage : httpLanguage,
        theme,
        wrap ? EditorView.lineWrapping : [],
        marks ? markers : [],
        EditorState.readOnly.of(readonly),
        EditorView.contentAttributes.of({ 'aria-label': label, spellcheck: 'false' }),
        EditorView.updateListener.of((u) => {
          if (u.docChanged && !applying) onchange?.(u.state.doc.toString());
        }),
      ],
    });
  }

  $effect(() => {
    view = new EditorView({ state: make(untrack(() => value)), parent: host });
    return () => view?.destroy();
  });
  $effect(() => {
    const next = value;
    if (!view || view.state.doc.toString() === next) return;
    applying = true;
    // A read-only view starts fresh so syntax state and scroll match the new message.
    if (readonly) view.setState(make(next));
    else view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: next } });
    applying = false;
  });

  export function find() {
    if (view) openSearchPanel(view);
  }
  export function selection() {
    const r = view!.state.selection.main;
    return { from: r.from, to: r.to };
  }
  export function replace(from: number, to: number, insert: string) {
    view?.dispatch({ changes: { from, to, insert }, selection: { anchor: from, head: from + insert.length } });
    view?.focus();
  }
</script>

<div class="editor" bind:this={host}></div>

<style>
  .editor { position: absolute; inset: 0; overflow: hidden; }
</style>
