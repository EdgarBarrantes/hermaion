<script lang="ts">
  import { b64ToBytes, decodeText, isBinary } from '../lib/bytes';
  import { size, time } from '../lib/format';
  import { prettyJson } from '../lib/pretty';
  import type { WsMessage } from '../lib/types';
  import CodeEditor from './CodeEditor.svelte';
  import HexView from './HexView.svelte';
  import Split from './Split.svelte';
  import VirtualList from './VirtualList.svelte';

  let { frames }: { frames: WsMessage[] } = $props();
  let selected = $state<number | null>(null);
  const frame = $derived(frames.find((f) => f.id === selected) ?? null);
  const data = $derived(frame ? b64ToBytes(frame.data_b64) : null);
  const preview = (f: WsMessage) => decodeText(b64ToBytes(f.data_b64.slice(0, 400))).text.replace(/\s+/g, ' ');
</script>

<div class="col">
  <div class="bar"><h2 class="in-title">WebSocket frames</h2><span class="dim">{frames.length}</span><p class="hint">Saffron went to the server, teal came back.</p></div>
  <div class="fill">
    <Split id="ws" dir="column" initial={0.65}>
      {#snippet a()}
        <VirtualList count={frames.length} label="Frames">
          {#snippet row(i)}
            {const f = $derived(frames[i])}
            <div class={['tr', { sel: selected === f.id }]} style="--cols: 40px 74px 56px 58px 1fr" role="button" tabindex="0" onclick={() => (selected = f.id)} onkeydown={(e) => e.key === 'Enter' && (selected = f.id)}>
              <span class={f.dir === 'out' ? 'out-title' : 'in-title'}>{f.dir}</span><span class="dim">{time(f.ts)}</span><span class="dim">{f.opcode}</span><span class="num">{size(f.len)}</span><span>{preview(f)}</span>
            </div>
          {/snippet}
        </VirtualList>
      {/snippet}
      {#snippet b()}
        {#if !data}<p class="empty">Select a frame to read it.</p>
        {:else if frame?.opcode === 'binary' || isBinary(data)}<HexView bytes={data} />
        {:else}<CodeEditor value={prettyJson(decodeText(data).text) ?? decodeText(data).text} bodyOnly readonly label="Frame" />{/if}
      {/snippet}
    </Split>
  </div>
</div>
