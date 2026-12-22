<script lang="ts">
  import { b64ToBytes, decodeText, decodeWire, isBinary } from '../lib/bytes';
  import { size, time } from '../lib/format';
  import { prettyJson } from '../lib/pretty';
  import type { WsMessage } from '../lib/types';
  import { attempt } from '../state/app.svelte';
  import CodeEditor from './CodeEditor.svelte';
  import HexView from './HexView.svelte';
  import Split from './Split.svelte';
  import VirtualList from './VirtualList.svelte';

  let { frames, gap = false, busy = false, retry, whole }: {
    frames: WsMessage[];
    /** Loading failed: frames after the last one are missing. */
    gap?: boolean;
    busy?: boolean;
    retry: () => void;
    whole: (f: WsMessage) => Promise<WsMessage | null>;
  } = $props();
  /** More than this is shown only when asked for. */
  const LIMIT = 256 * 1024;
  let selected = $state<number | null>(null);
  const frame = $derived(frames.find((f) => f.id === selected) ?? null);
  let fetched = $state.raw<WsMessage | null>(null);
  let loadAll = $state(false);
  $effect(() => {
    const f = frame;
    loadAll = false;
    if (!f || (f.stored ?? 0) <= (f.data_b64.length * 3) / 4) return;
    attempt(whole(f)).then((m) => m && (fetched = m));
  });
  const data = $derived(frame ? b64ToBytes(fetched?.id === frame.id ? fetched.data_b64 : frame.data_b64) : null);
  const clipped = $derived(!!data && !loadAll && data.length > LIMIT);
  const shown = $derived.by(() => {
    if (!data) return '';
    if (clipped) return decodeWire(data.subarray(0, LIMIT));
    const text = decodeWire(data);
    return prettyJson(text) ?? text;
  });
  const preview = (f: WsMessage) => decodeText(b64ToBytes(f.data_b64.slice(0, 400))).text.replace(/\s+/g, ' ');
</script>

<div class="col">
  <div class="bar"><h2 class="in-title">WebSocket frames</h2><span class="dim">{frames.length}</span><p class="hint">Saffron went to the server, teal came back.</p></div>
  <div class="fill">
    <Split id="ws" dir="column" initial={0.65}>
      {#snippet a()}
        <VirtualList count={frames.length + (gap ? 1 : 0)} label="Frames">
          {#snippet row(i)}
            {const f = $derived(frames[i])}
            {#if !f}
              <div class="gap" role="alert">Frames after this point could not be loaded. <button class="btn" disabled={busy} onclick={retry}>Retry</button></div>
            {:else}
              <div class={['tr', { sel: selected === f.id }]} style="--cols: 40px 74px 56px 58px 1fr" role="button" tabindex="0" onclick={() => (selected = f.id)} onkeydown={(e) => e.key === 'Enter' && (selected = f.id)}>
              <span class={f.dir === 'out' ? 'out-title' : 'in-title'}>{f.dir}</span><span class="dim">{time(f.ts)}</span><span class="dim">{f.opcode}</span><span class="num">{size(f.len)}</span><span>{preview(f)}</span>
              </div>
            {/if}
          {/snippet}
        </VirtualList>
      {/snippet}
      {#snippet b()}
        {#if !data}<p class="empty">Select a frame to read it.</p>
        {:else if frame?.opcode === 'binary' || isBinary(data)}<HexView bytes={data} />
        {:else}
          <div class="col">
            {#if clipped}<div class="bar">Showing the first {size(LIMIT)} of {size(data.length)}. <button class="btn" onclick={() => (loadAll = true)}>Load all</button></div>{/if}
            <div class="fill"><CodeEditor value={shown} bodyOnly readonly label="Frame" /></div>
          </div>
        {/if}
      {/snippet}
    </Split>
  </div>
</div>

<style>
  .gap { height: 22px; display: flex; gap: 8px; align-items: center; padding: 0 8px; background: var(--raise); font-size: 12px; }
  .gap .btn { height: 18px; line-height: 1; }
</style>
