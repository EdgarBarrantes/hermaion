<script lang="ts">
  import { untrack, type Snippet } from 'svelte';

  let { id, dir = 'row', initial = 0.5, a, b }: { id: string; dir?: 'row' | 'column'; initial?: number; a: Snippet; b: Snippet } = $props();

  let el: HTMLDivElement;
  let size = $state(untrack(() => Number(localStorage.getItem('hermaion.split.' + id)) || initial));

  function set(v: number) {
    size = Math.min(0.88, Math.max(0.12, v));
    localStorage.setItem('hermaion.split.' + id, size.toFixed(3));
  }
  function down(e: PointerEvent) {
    const handle = e.currentTarget as HTMLElement;
    handle.setPointerCapture(e.pointerId);
    const move = (ev: PointerEvent) => {
      const r = el.getBoundingClientRect();
      set(dir === 'row' ? (ev.clientX - r.left) / r.width : (ev.clientY - r.top) / r.height);
    };
    handle.onpointermove = move;
    handle.onpointerup = () => (handle.onpointermove = null);
  }
  function key(e: KeyboardEvent) {
    const step = e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -0.03 : e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 0.03 : 0;
    if (!step) return;
    e.preventDefault();
    set(size + step);
  }
</script>

<div class="split {dir}" bind:this={el}>
  <div class="pane" style:flex-basis="{size * 100}%">{@render a()}</div>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div class="handle" role="separator" tabindex="0" aria-label="Resize panes" aria-orientation={dir === 'row' ? 'vertical' : 'horizontal'} aria-valuenow={Math.round(size * 100)} onpointerdown={down} onkeydown={key} ondblclick={() => set(initial)}></div>
  <div class="pane last">{@render b()}</div>
</div>

<style>
  .split { display: flex; height: 100%; width: 100%; min-height: 0; min-width: 0; }
  .column { flex-direction: column; }
  .pane { flex: 0 0 auto; min-width: 0; min-height: 0; position: relative; overflow: hidden; }
  .last { flex: 1 1 0; }
  .handle { flex: none; background: var(--line); touch-action: none; }
  .row > .handle { width: 4px; cursor: col-resize; }
  .column > .handle { height: 4px; cursor: row-resize; }
  .handle:hover, .handle:focus-visible { background: var(--focus); outline: none; }
</style>
