<script lang="ts">
  import { openLab, openSite } from '../state/launch.svelte';

  let url = $state('');
  let busy = $state('');
  let error = $state('');
  async function run(what: string, work: () => Promise<unknown>) {
    busy = what;
    error = '';
    try {
      await work();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
    busy = '';
  }
</script>

<div class="ways">
  <div>
    <button class="btn primary" disabled={!!busy} onclick={() => run('lab', () => openLab('/learn'))}>{busy === 'lab' ? 'Starting the lab' : 'Open the practice lab'}</button>
    <p class="hint">A small shop full of security holes, on this computer, with a course. The best place to begin.</p>
  </div>
  <form onsubmit={(e) => { e.preventDefault(); run('site', () => openSite(url)); }}>
    <span class="row"><input type="text" class="mono" aria-label="Address of the site" placeholder="Site address" bind:value={url} /><button class="btn" disabled={!!busy}>{busy === 'site' ? 'Opening' : 'Open a browser'}</button></span>
    <p class="hint">For a site of your own, or one you have permission to test.</p>
  </form>
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}

<style>
  .ways { display: grid; grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); gap: 12px 24px; align-items: start; }
  .row { display: flex; gap: 6px; }
  input { flex: 1; }
  .hint { margin-top: 4px; }
  .error { margin: 8px 0 0; max-width: 70ch; }
</style>
