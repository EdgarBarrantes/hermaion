<script lang="ts">
  import { onMount } from 'svelte';
  import Overlays from './components/Overlays.svelte';
  import ScopeBanner from './components/ScopeBanner.svelte';
  import Decoder from './screens/Decoder.svelte';
  import Extensions from './screens/Extensions.svelte';
  import History from './screens/History.svelte';
  import Intercept from './screens/Intercept.svelte';
  import Intruder from './screens/Intruder.svelte';
  import Repeater from './screens/Repeater.svelte';
  import ScreenGuide from './components/ScreenGuide.svelte';
  import Start from './screens/Start.svelte';
  import Settings from './screens/Settings.svelte';
  import Target from './screens/Target.svelte';
  import { app, held as hold, go, SCREENS, start, toggleIntercept, type ScreenId } from './state/app.svelte';
  import { reload } from './state/history.svelte';
  import { STEPS, steps, toggleGuide } from './state/steps.svelte';
  import { passedNote } from './lib/format';

  const views = { start: Start, history: History, intercept: Intercept, target: Target, repeater: Repeater, intruder: Intruder, decoder: Decoder, extensions: Extensions, settings: Settings };
  // A screen is built on first visit and then kept, so editors and scroll positions survive.
  let visited = $state<Partial<Record<ScreenId, boolean>>>({ history: true });
  $effect.pre(() => {
    visited[app.screen] = true;
  });
  $effect(() => {
    document.documentElement.dataset.theme = app.light ? 'light' : 'dark';
  });
  const held = $derived(hold.state.queue.length);
  const passed = $derived(hold.state.passed);
  $effect(() => {
    document.title = held ? `(${held} held) Hermaion` : 'Hermaion';
  });
  onMount(() => {
    const stop = start();
    reload();
    return stop;
  });

  function key(e: KeyboardEvent) {
    const inField = !!(e.target as HTMLElement).closest?.('input, textarea, select, .cm-editor');
    const consume = () => {
      e.preventDefault();
      e.stopPropagation();
    };
    if (e.key === 'Escape' && (app.menu || app.palette || app.help || app.ask)) {
      consume();
      app.menu = null;
      app.palette = app.help = false;
      app.ask?.done(null);
    } else if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === 'k') {
      consume();
      app.palette = !app.palette;
    } else if (app.ask || app.palette) return;
    else if (e.altKey && /^Digit[0-8]$/.test(e.code)) {
      consume();
      go(SCREENS[Number(e.code.slice(5))].id);
    } else if (e.altKey && e.code === 'KeyI') {
      consume();
      toggleIntercept();
    } else if (!inField && !e.ctrlKey && !e.metaKey && !e.altKey) {
      if (e.key === '?') {
        consume();
        app.help = !app.help;
      } else if (app.screen !== 'history' && /^[0-8]$/.test(e.key)) {
        consume();
        go(SCREENS[Number(e.key)].id);
      }
    }
  }
  $effect(() => {
    addEventListener('keydown', key, true);
    return () => removeEventListener('keydown', key, true);
  });

  const conn = { open: 'Live', connecting: 'Connecting', closed: 'Disconnected, retrying', full: 'Not live: too many Hermaion windows open. Close one.' };
</script>

<div class={['shell', { holding: held > 0 }]}>
  <nav aria-label="Screens">
    <div class="brand">
      <svg viewBox="0 0 16 16" width="20" height="20" aria-hidden="true"><path d="M2 5h10L9 2" stroke="var(--out)" /><path d="M14 11H4l3 3" stroke="var(--in)" /></svg>
      <span>Hermaion</span>
    </div>
    {#each SCREENS as s, i (s.id)}
      <button class={[{ on: app.screen === s.id }]} aria-current={app.screen === s.id ? 'page' : undefined} title="{s.label} (Alt+{i})" onclick={() => go(s.id)}>
        {s.label}
        {#if s.id === 'intercept' && held}<b>{held}</b>{/if}
      </button>
    {/each}
    <span class="grow"></span>
    {#if app.screen !== 'start'}<button aria-pressed={steps.guide} onclick={toggleGuide} title="Explain each screen">Guide</button>{/if}
    <button onclick={() => (app.palette = true)} title="Command palette (Ctrl+K)">Commands</button>
    <button onclick={() => (app.help = true)} title="Keyboard shortcuts (?)">Keys</button>
  </nav>

  <main>
    <ScopeBanner />
    <div class="screens">
      {#each SCREENS as s (s.id)}
        {#if visited[s.id]}
          {const View = $derived(views[s.id])}
          <div class={['screen', { hidden: app.screen !== s.id }]}>
            {#if s.id !== 'start'}<ScreenGuide screen={s.id} />{/if}
            <div class="view"><View /></div>
          </div>
        {/if}
      {/each}
    </div>
  </main>

  <footer>
    <span class="mono">proxy {app.status?.proxy_addr ?? '...'}</span>
    <span class="mono">{app.flowCount.toLocaleString()} flows</span>
    <button class={['chip', { on: hold.state.enabled }]} onclick={toggleIntercept} title="Alt+I">Intercept {hold.state.enabled ? 'on' : 'off'}</button>
    {#if held}<button class="chip alert" onclick={() => go('intercept')}>{held} held, waiting for you</button>{/if}
    {#if passed}<button class="chip passed" onclick={() => go('intercept')}>{passedNote(passed)}</button>{/if}
    {#if app.storage?.full}<span role="alert"><button class="chip alert" onclick={() => go('settings')}>Project is full: new bodies are not stored. Delete flows or raise the limit in Settings.</button></span>{/if}
    {#if steps.done.length < STEPS.length && app.screen !== 'start'}<button class="chip" onclick={() => go('start')}>First steps: {steps.done.length} of {STEPS.length}</button>{/if}
    <span class="wire" title="Latest responses, coloured by status class" aria-hidden="true">
      {#each app.wire as w, i (i)}<i class={w.cls}></i>{/each}
    </span>
    <span class="conn {app.connection}" role="status">{conn[app.connection]}</span>
  </footer>
</div>

<Overlays />

<style>
  .shell { display: grid; grid-template: 'nav main' minmax(0, 1fr) 'foot foot' 24px / 92px minmax(0, 1fr); height: 100%; }
  nav { grid-area: nav; background: var(--panel); border-right: 1px solid var(--line); display: flex; flex-direction: column; min-height: 0; overflow: auto; }
  .brand { display: flex; flex-direction: column; align-items: center; gap: 2px; padding: 8px 0 10px; font-weight: 800; letter-spacing: 0.01em; }
  .brand path { fill: none; stroke-width: 2; }
  nav button { display: flex; justify-content: space-between; align-items: center; background: none; border: 0; border-left: 3px solid transparent; padding: 6px 8px; cursor: pointer; color: var(--dim); text-align: left; }
  nav button:hover { color: var(--text); }
  nav button.on { color: var(--text); background: var(--bg); border-left-color: var(--out); }
  nav b { background: var(--held); color: var(--bg); border-radius: 8px; padding: 0 5px; font-size: 11px; }
  main { grid-area: main; position: relative; display: flex; flex-direction: column; min-width: 0; min-height: 0; }
  .screens { flex: 1; position: relative; min-height: 0; }
  .screen { position: absolute; inset: 0; display: flex; flex-direction: column; }
  .view { flex: 1; min-height: 0; position: relative; }
  .screen.hidden { display: none; }
  footer { grid-area: foot; display: flex; align-items: center; gap: 16px; padding: 0 10px; background: var(--panel); border-top: 1px solid var(--line); font-size: 12px; white-space: nowrap; overflow: hidden; }
  .holding footer { border-top: 2px solid var(--held); }
  .holding main::after { content: ''; position: absolute; inset: 0 0 auto 0; height: 2px; background: var(--held); }
  .chip { background: none; border: 0; cursor: pointer; padding: 0; color: var(--dim); }
  .chip.on { color: var(--held); }
  .chip.alert { background: var(--held); color: var(--bg); font-weight: 700; padding: 0 8px; border-radius: 3px; }
  .chip.passed { color: var(--warn); }
  .conn.full::before { background: var(--bad); }
  .wire { flex: 1; display: flex; justify-content: flex-end; align-items: center; gap: 1px; overflow: hidden; min-width: 0; }
  .wire i { width: 2px; height: 11px; background: currentColor; flex: none; }
  .conn::before { content: ''; display: inline-block; width: 7px; height: 7px; border-radius: 4px; background: var(--warn); margin-right: 6px; }
  .conn.open::before { background: var(--ok); }
  .conn.closed::before { background: var(--bad); }
</style>
