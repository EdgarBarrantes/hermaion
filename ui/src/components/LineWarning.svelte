<script lang="ts">
  import type { LineProblem } from '../lib/requestline';

  let { problem, stopped, onencode, onsend }: { problem: LineProblem; stopped: boolean; onencode: () => void; onsend: () => void } = $props();
</script>

<div class={['line-warning', { stopped }]} role={stopped ? 'alert' : 'status'}>
  <span>{#if stopped}<strong>Not sent yet.</strong> {/if}{problem.message}</span>
  {#if problem.changes.length}<button class="btn" onclick={onencode}>URL-encode it</button>{/if}
  <button class="btn" onclick={onsend}>Send as it is</button>
</div>

<style>
  .line-warning { flex: none; display: flex; gap: 8px; align-items: center; flex-wrap: wrap; padding: 4px 8px; background: var(--panel); border-top: 1px solid var(--line); border-left: 3px solid var(--warn); font-size: 12px; }
  span { flex: 1 1 28ch; }
  .stopped { border-left-color: var(--held); }
  strong { color: var(--held); }
</style>
