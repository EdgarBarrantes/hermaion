<script lang="ts">
  import { GUIDE } from '../lib/guide';
  import { steps, toggleGuide } from '../state/steps.svelte';

  let { screen }: { screen: keyof typeof GUIDE } = $props();
  const g = $derived(GUIDE[screen]);
</script>

{#if steps.guide}
  <aside aria-label="Guide">
    <p class="what"><strong>{g.what}</strong><button class="btn plain" onclick={toggleGuide} title="Bring it back with Guide, at the bottom left">Hide guide</button></p>
    <ol>{#each g.steps as s}<li>{s}</li>{/each}</ol>
    <p class="tip">{g.tip}</p>
  </aside>
{/if}

<style>
  aside { flex: none; padding: 6px 10px 8px; background: var(--raise); border-bottom: 1px solid var(--line); }
  p { margin: 0; }
  .what { display: flex; justify-content: space-between; align-items: center; gap: 12px; }
  .tip { color: var(--dim); }
  ol { display: grid; grid-template-columns: repeat(auto-fit, minmax(260px, 1fr)); gap: 2px 24px; margin: 2px 0 4px; padding: 0; list-style: none; counter-reset: step; }
  li { counter-increment: step; padding-left: 20px; position: relative; max-width: 60ch; }
  li::before { content: counter(step); position: absolute; left: 0; color: var(--out); font-weight: 800; }
</style>
