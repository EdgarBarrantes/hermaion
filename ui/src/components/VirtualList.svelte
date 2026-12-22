<script lang="ts">
  import { tick, type Snippet } from 'svelte';

  let { count, rowHeight = 22, row, version = 0, onend, onfirst, label }: {
    count: number;
    rowHeight?: number;
    row: Snippet<[number]>;
    /** Change this to redraw rows whose data changed in place. */
    version?: number;
    onend?: () => void;
    /** Reports the index of the top visible row. */
    onfirst?: (index: number) => void;
    label?: string;
  } = $props();

  let el: HTMLDivElement;
  let top = $state(0);
  let height = $state(0);
  let saved = 0;

  const first = $derived(Math.max(0, Math.floor(top / rowHeight) - 6));
  const visible = $derived.by(() => {
    version;
    const n = Math.min(count - first, Math.ceil(height / rowHeight) + 12);
    return Array.from({ length: Math.max(0, n) }, (_, i) => ({ i: first + i, v: version }));
  });

  function scrolled() {
    if (!el.clientHeight) return;
    top = saved = el.scrollTop;
    onfirst?.(Math.floor(top / rowHeight));
    check();
  }
  function check() {
    if (onend && height && (count * rowHeight - top - height) < rowHeight * 40) onend();
  }
  $effect(() => {
    const ro = new ResizeObserver(() => {
      const was = height;
      height = el.clientHeight;
      // Hidden screens lose their scroll position; put it back.
      if (!was && height) el.scrollTop = saved;
    });
    ro.observe(el);
    return () => ro.disconnect();
  });
  $effect(() => {
    count;
    height;
    check();
  });

  export async function shift(rows: number) {
    // Only when scrolled away from the top, where staying put means moving with the data.
    if (!rows || !el || saved < rowHeight) return;
    const target = saved + rows * rowHeight;
    await tick();
    el.scrollTop = target;
    top = saved = el.scrollTop;
  }
  export function scrollToIndex(i: number) {
    const y = i * rowHeight;
    if (y < el.scrollTop) el.scrollTop = y;
    else if (y + rowHeight > el.scrollTop + el.clientHeight) el.scrollTop = y + rowHeight - el.clientHeight;
    scrolled();
  }
</script>

<div class="scroll" bind:this={el} onscroll={scrolled} role="rowgroup" aria-label={label}>
  <div style:height="{count * rowHeight}px">
    <div style:transform="translateY({first * rowHeight}px)">
      {#each visible as item (item.i)}
        {@render row(item.i)}
      {/each}
    </div>
  </div>
</div>

<style>
  .scroll { position: absolute; inset: 0; overflow: auto; scrollbar-gutter: stable; overflow-anchor: none; contain: strict; }
</style>
