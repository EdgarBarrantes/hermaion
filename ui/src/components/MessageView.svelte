<script lang="ts">
  import { decodeWire, isBinary } from '../lib/bytes';
  import { size } from '../lib/format';
  import { headerValue, messageBytes, parseHead } from '../lib/http';
  import { offload } from '../lib/offload';
  import { formatBody, VIEW_MAX } from '../lib/pretty';
  import type { Message } from '../lib/types';
  import CodeEditor from './CodeEditor.svelte';
  import HexView from './HexView.svelte';

  let { message, original = null, side, empty = 'Nothing to show.', extra = '' }: {
    message: Message | null;
    original?: Message | null;
    side: 'request' | 'response';
    empty?: string;
    extra?: string;
  } = $props();

  const LIMIT = 256 * 1024;
  /** Larger bodies are formatted off the page's thread: some take hundreds of milliseconds. */
  const FORMAT_INLINE = 64 * 1024;
  const HEADER_ROWS = 1000;
  type Tab = 'pretty' | 'raw' | 'hex' | 'headers';
  let tab = $state<Tab>((localStorage.getItem('hermaion.tab.' + 'view') as Tab) || 'pretty');
  let showOriginal = $state(false);
  let loadAll = $state(false);
  let editor: CodeEditor | undefined = $state();

  const shown = $derived(showOriginal && original ? original : message);
  let lastRaw = '';
  $effect.pre(() => {
    const raw = message?.raw_b64 ?? '';
    if (raw !== lastRaw) {
      lastRaw = raw;
      loadAll = false;
      showOriginal = false;
    }
  });

  const parts = $derived.by(() => {
    if (!shown) return null;
    const { raw, head, body } = messageBytes(shown);
    // Head lines end at the first blank one, so only the tail can hold several newlines.
    const rawHead = decodeWire(head);
    const headText = rawHead.replace(/\r\n/g, '\n');
    let end = headText.length;
    while (headText[end - 1] === '\n') end--;
    const parsed = parseHead(head);
    return { raw, head, body, rawHead, headText: headText.slice(0, end), parsed, binary: isBinary(body), type: headerValue(parsed.headers, 'content-type') ?? '' };
  });

  const effective = $derived<Tab>(parts?.binary && (tab === 'pretty' || tab === 'raw') ? 'hex' : tab);
  const clipped = $derived(!!parts && !loadAll && parts.body.length > LIMIT);

  // What can be shown as text: the first part until asked, and never more than the ceiling.
  const source = $derived.by(() => {
    if (!parts || (effective !== 'pretty' && effective !== 'raw')) return null;
    const max = clipped ? LIMIT : VIEW_MAX;
    // As in the editors: a byte that is not UTF-8 shows as that byte and is copied as that byte.
    const s = decodeWire(parts.body.subarray(0, max));
    // Raw keeps every CR and LF. Pretty lays the message out again, so there CRLF is just a break.
    const exact = effective === 'raw';
    return { exact, head: exact ? parts.rawHead : parts.headText, body: exact ? s : s.replace(/\r\n/g, '\n'), type: parts.type, format: !exact && !clipped };
  });

  // Small bodies are formatted at once. Larger ones go to a worker and show as they are until then.
  const formatter = offload();
  $effect(() => () => formatter.stop());
  let later = $state.raw<{ of: object; text: string; note: string } | null>(null);
  $effect(() => {
    const s = source;
    if (!s?.format || s.body.length <= FORMAT_INLINE) return;
    formatter.run({ op: 'format', text: s.body, type: s.type }).then(
      (r) => (later = { of: s, ...r }),
      (e: Error) => (later = { of: s, text: s.body, note: e.message }),
    );
  });
  const shownBody = $derived.by(() => {
    const s = source;
    if (!s) return null;
    if (!s.format) return { text: s.body, note: '' };
    if (s.body.length <= FORMAT_INLINE) return formatBody(s.body, s.type);
    return later?.of === s ? later : { text: s.body, note: 'Formatting.' };
  });
  // Long lines are wrapped by the editor, so these are the lines as received.
  const text = $derived(
    !source || !shownBody ? '' : source.exact ? source.head + shownBody.text : source.head + (shownBody.text ? '\n\n' + shownBody.text : '\n'),
  );

  function pick(t: Tab) {
    tab = t;
    localStorage.setItem('hermaion.tab.view', t);
  }
  const TABS: [Tab, string][] = [['pretty', 'Pretty'], ['raw', 'Raw'], ['hex', 'Hex'], ['headers', 'Headers']];
</script>

<div class="col view">
  <div class="bar">
    <h2 class={side === 'request' ? 'out-title' : 'in-title'}>{side === 'request' ? 'Request' : 'Response'}</h2>
    <div class="seg" role="tablist">
      {#each TABS as [id, label] (id)}
        <button role="tab" aria-selected={effective === id} class={[{ on: effective === id }]} disabled={!!parts?.binary && (id === 'pretty' || id === 'raw')} onclick={() => pick(id)}>{label}</button>
      {/each}
    </div>
    <span class="grow"></span>
    {#if original}
      <label class="check" title="This message was changed by intercept or a match and replace rule"><input type="checkbox" bind:checked={showOriginal} />Show original</label>
    {/if}
    {#if parts}<span class="dim mono length">{size(parts.body.length)}{shown?.content_encoding ? ` ${shown.content_encoding}${shown.decoded ? ' decoded' : ''}` : ''}</span>{/if}
    {#if effective === 'pretty' || effective === 'raw'}<button class="btn plain" title="Find in message (Ctrl+F)" onclick={() => editor?.find()}>Find</button>{/if}
  </div>
  {#if extra}<div class="meta dim mono" data-testid="meta">{extra}</div>{/if}
  {#if shown?.truncated}<div class="note">Only the first part of this body was stored (a size or memory limit, or a full project).</div>{/if}
  {#if clipped && (effective === 'pretty' || effective === 'raw')}
    <div class="note">Showing the first {size(LIMIT)} of {size(parts!.body.length)}. <button class="btn" onclick={() => (loadAll = true)}>Load all</button></div>
  {/if}
  {#if shownBody?.note}<div class="note">{shownBody.note}</div>{/if}
  {#if parts && parts.body.length > VIEW_MAX && !clipped && (effective === 'pretty' || effective === 'raw')}
    <div class="note">Text view shows the first {size(VIEW_MAX)}. Hex shows the whole body.</div>
  {/if}
  <div class="fill">
    {#if !parts}
      <p class="empty">{empty}</p>
    {:else if effective === 'hex'}
      <HexView bytes={parts.raw} />
    {:else if effective === 'headers'}
      <div class="headers">
        <p class="mono start">{parts.parsed.startLine}</p>
        <table>
          <tbody>
            {#each parts.parsed.headers.slice(0, HEADER_ROWS) as [name, value], i (i)}
              <tr><th>{name}</th><td>{value}</td></tr>
            {/each}
          </tbody>
        </table>
        {#if parts.parsed.headers.length > HEADER_ROWS}<p class="dim">Showing the first {HEADER_ROWS} of {parts.parsed.headers.length} headers. Raw shows all.</p>{/if}
      </div>
    {:else}
      {#key effective}
        <CodeEditor bind:this={editor} value={text} readonly ends={effective === 'raw'} label="{side} text" />
      {/key}
    {/if}
  </div>
</div>

<style>
  .view { container-type: inline-size; }
  @container (max-width: 430px) {
    .length { visibility: hidden; width: 0; }
    .bar { gap: 4px; }
  }
  .bar { flex-wrap: nowrap; overflow: hidden; white-space: nowrap; }
  .meta { flex: none; padding: 2px 8px; border-bottom: 1px solid var(--line); white-space: pre-wrap; overflow-wrap: anywhere; }
  .bar h2, .seg, .bar .btn { flex: none; }
  .note { background: var(--raise); padding: 3px 8px; font-size: 12px; display: flex; gap: 8px; align-items: center; }
  .headers { position: absolute; inset: 0; overflow: auto; padding: 6px 8px; }
  .start { margin: 0 0 8px; font-weight: 700; word-break: break-all; }
  table { border-collapse: collapse; width: 100%; font: 12px var(--mono); }
  th { text-align: left; color: var(--focus); font-weight: 400; vertical-align: top; padding: 2px 16px 2px 0; white-space: nowrap; }
  td { word-break: break-all; padding: 2px 0; user-select: text; }
  tr { border-bottom: 1px solid var(--line); }
</style>
