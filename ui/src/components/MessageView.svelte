<script lang="ts">
  import { decodeText, isBinary, bytesToLatin1 } from '../lib/bytes';
  import { size } from '../lib/format';
  import { headerValue, messageBytes, parseHead } from '../lib/http';
  import { prettyForm, prettyJson, prettyMarkup, wrapLongLines } from '../lib/pretty';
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
  type Tab = 'pretty' | 'raw' | 'hex' | 'headers';
  let tab = $state<Tab>((localStorage.getItem('hermes.tab.' + 'view') as Tab) || 'pretty');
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
    const headText = decodeText(head).text.replace(/\r\n/g, '\n').replace(/\n+$/, '');
    const parsed = parseHead(head);
    return { raw, head, body, headText, parsed, binary: isBinary(body), type: headerValue(parsed.headers, 'content-type') ?? '' };
  });

  const effective = $derived<Tab>(parts?.binary && (tab === 'pretty' || tab === 'raw') ? 'hex' : tab);
  const clipped = $derived(!!parts && !loadAll && parts.body.length > LIMIT);

  const text = $derived.by(() => {
    if (!parts || (effective !== 'pretty' && effective !== 'raw')) return '';
    const body = clipped ? parts.body.subarray(0, LIMIT) : parts.body;
    let s = clipped ? bytesToLatin1(body) : decodeText(body).text;
    s = s.replace(/\r\n/g, '\n');
    if (effective === 'pretty' && !clipped) {
      const t = parts.type.toLowerCase();
      if (t.includes('json') || /^\s*[[{]/.test(s)) s = prettyJson(s) ?? s;
      else if (/html|xml|svg/.test(t)) s = prettyMarkup(s);
      else if (t.includes('x-www-form-urlencoded')) s = prettyForm(s);
    }
    return parts.headText + (s ? '\n\n' + wrapLongLines(s) : '\n');
  });

  function pick(t: Tab) {
    tab = t;
    localStorage.setItem('hermes.tab.view', t);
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
    <span class="grow dim mono extra" title={extra}>{extra}</span>
    {#if original}
      <label class="check" title="This message was changed by intercept or a match and replace rule"><input type="checkbox" bind:checked={showOriginal} />Show original</label>
    {/if}
    {#if parts}<span class="dim mono length">{size(parts.body.length)}{shown?.content_encoding ? ` ${shown.content_encoding} decoded` : ''}</span>{/if}
    {#if effective === 'pretty' || effective === 'raw'}<button class="btn plain" title="Find in message (Ctrl+F)" onclick={() => editor?.find()}>Find</button>{/if}
  </div>
  {#if shown?.truncated}<div class="note">Only the first part of this body was stored (it is over the size limit).</div>{/if}
  {#if clipped && (effective === 'pretty' || effective === 'raw')}
    <div class="note">Showing the first {size(LIMIT)} of {size(parts!.body.length)}. <button class="btn" onclick={() => (loadAll = true)}>Load all</button></div>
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
            {#each parts.parsed.headers as [name, value], i (i)}
              <tr><th>{name}</th><td>{value}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else}
      <CodeEditor bind:this={editor} value={text} readonly label="{side} text" />
    {/if}
  </div>
</div>

<style>
  .view { container-type: inline-size; }
  @container (max-width: 430px) {
    .length, .extra { visibility: hidden; width: 0; }
    .bar { gap: 4px; }
  }
  .bar { flex-wrap: nowrap; overflow: hidden; white-space: nowrap; }
  .extra { overflow: hidden; text-overflow: ellipsis; }
  .bar h2, .seg, .bar .btn { flex: none; }
  .note { background: var(--raise); padding: 3px 8px; font-size: 12px; display: flex; gap: 8px; align-items: center; }
  .headers { position: absolute; inset: 0; overflow: auto; padding: 6px 8px; }
  .start { margin: 0 0 8px; font-weight: 700; word-break: break-all; }
  table { border-collapse: collapse; width: 100%; font: 12px var(--mono); }
  th { text-align: left; color: var(--focus); font-weight: 400; vertical-align: top; padding: 2px 16px 2px 0; white-space: nowrap; }
  td { word-break: break-all; padding: 2px 0; user-select: text; }
  tr { border-bottom: 1px solid var(--line); }
</style>
