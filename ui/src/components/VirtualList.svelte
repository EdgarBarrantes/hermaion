<script lang="ts">
  import { tick, type Snippet } from 'svelte';
  import { scrollMap } from '../lib/virtual';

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
  /** Position in the list, in pixels. Not the scroll position when the list is very tall. */
  let top = $state(0);
  let height = $state(0);
  /** The element's own scroll position. */
  let scrollY = $state(0);
  let saved = 0;

  const map = $derived(scrollMap(count * rowHeight, height));
  const first = $derived(Math.max(0, Math.floor(top / rowHeight) - 6));
  const offset = $derived(map.scaled ? scrollY - (top - first * rowHeight) : first * rowHeight);
  const visible = $derived.by(() => {
    version;
    const n = Math.min(count - first, Math.ceil(height / rowHeight) + 12);
    return Array.from({ length: Math.max(0, n) }, (_, i) => ({ i: first + i, v: version }));
  });

  function moved() {
    saved = top;
    onfirst?.(Math.floor(top / rowHeight));
    check();
  }
  function scrolled() {
    if (!el.clientHeight) return;
    // A position set by go() stays exact; only the user's own scrolling is mapped back.
    if (el.scrollTop === scrollY) return;
    scrollY = el.scrollTop;
    top = map.virtual(scrollY);
    moved();
  }
  function go(to: number) {
    if (!map.scaled) {
      el.scrollTop = to;
      return scrolled();
    }
    top = Math.max(0, Math.min(to, count * rowHeight - height));
    el.scrollTop = map.scroll(top);
    scrollY = el.scrollTop;
    moved();
  }
  function check() {
    if (onend && height && (count * rowHeight - top - height) < rowHeight * 40) onend();
  }
  // In a very tall list one scrolled pixel is several list pixels, so wheel and keys move
  // the list by their own distance.
  $effect(() => {
    if (!map.scaled) return;
    const wheel = (e: WheelEvent) => {
      if (e.ctrlKey) return;
      e.preventDefault();
      go(top + e.deltaY * (e.deltaMode === 1 ? rowHeight : e.deltaMode === 2 ? height : 1));
    };
    const keys = (e: KeyboardEvent) => {
      const by = { ArrowDown: rowHeight, ArrowUp: -rowHeight, PageDown: height, PageUp: -height }[e.key];
      if (by === undefined || e.target !== el) return;
      e.preventDefault();
      go(top + by);
    };
    el.addEventListener('wheel', wheel, { passive: false });
    el.addEventListener('keydown', keys);
    return () => {
      el.removeEventListener('wheel', wheel);
      el.removeEventListener('keydown', keys);
    };
  });
  $effect(() => {
    const ro = new ResizeObserver(() => {
      const was = height;
      height = el.clientHeight;
      // Hidden screens lose their scroll position; put it back.
      if (!was && height) tick().then(() => go(saved));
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
    go(target);
  }
  export function scrollToIndex(i: number) {
    const y = i * rowHeight;
    if (y < top) go(y);
    else if (y + rowHeight > top + el.clientHeight) go(y + rowHeight - el.clientHeight);
    else scrolled();
  }
</script>

<div class="scroll" bind:this={el} onscroll={scrolled} role="rowgroup" aria-label={label}>
  <div style:height="{map.size}px" style:overflow={map.scaled ? 'hidden' : null}>
    <div style:transform="translateY({offset}px)">
      {#each visible as item (item.i)}
        {@render row(item.i)}
      {/each}
    </div>
  </div>
</div>

<style>
  .scroll { position: absolute; inset: 0; overflow: auto; scrollbar-gutter: stable; overflow-anchor: none; contain: strict; }
</style>
