<script lang="ts">
  import VirtualList from './VirtualList.svelte';

  let { bytes }: { bytes: Uint8Array } = $props();

  function line(i: number) {
    const part = bytes.subarray(i * 16, i * 16 + 16);
    let hex = '';
    let text = '';
    for (let j = 0; j < 16; j++) {
      hex += j < part.length ? part[j].toString(16).padStart(2, '0') + ' ' : '   ';
      if (j === 7) hex += ' ';
      if (j < part.length) text += part[j] >= 32 && part[j] < 127 ? String.fromCharCode(part[j]) : '.';
    }
    return { offset: (i * 16).toString(16).padStart(8, '0'), hex, text };
  }
</script>

{#key bytes}
  <VirtualList count={Math.ceil(bytes.length / 16)} rowHeight={18} label="Hex dump">
    {#snippet row(i)}
      {const l = $derived(line(i))}
      <div class="hex"><span class="dim">{l.offset}</span><span>{l.hex}</span><span class="in-title">{l.text}</span></div>
    {/snippet}
  </VirtualList>
{/key}

<style>
  .hex { height: 18px; font: 12px/18px var(--mono); white-space: pre; display: flex; gap: 14px; padding: 0 8px; }
</style>
