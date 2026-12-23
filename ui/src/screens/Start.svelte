<script lang="ts">
  import OpenBrowser from '../components/OpenBrowser.svelte';
  import { attempt, go, held, setIntercept, type ScreenId } from '../state/app.svelte';
  import { openLab } from '../state/launch.svelte';
  import { restart, STEPS, steps, type StepId } from '../state/steps.svelte';

  const TITLES: Record<StepId, string> = {
    browse: 'Open a browser',
    read: 'Read a request',
    resend: 'Change it and send it again',
    hold: 'Stop a request on its way',
    attack: 'Try many values at once',
  };
  const current = $derived(STEPS.find((s) => !steps.done.includes(s)));

  const TOOLS: [string, ScreenId, string][] = [
    ['See what the browser sends and gets back', 'history', 'History'],
    ['Change a request before the site sees it', 'intercept', 'Intercept'],
    ['Send one request again with a change', 'repeater', 'Repeater'],
    ['Try a list of passwords, ids or payloads', 'intruder', 'Intruder'],
    ['Read a cookie, token or encoded text', 'decoder', 'Decoder'],
    ['See the pages of a site, and choose what to test', 'target', 'Target'],
    ['Make it do something new, with your own extension', 'extensions', 'Extensions'],
    ['Use your own browser or an AI assistant', 'settings', 'Settings'],
  ];
</script>

<div class="page">
  <header>
    <h1>See and change what your browser says to a website</h1>
    <div class="path" role="img" aria-label="Your browser sends requests through Hermaion to the website, and the responses come back the same way.">
      <span class="stop">Your browser</span>
      <span class="wires"><i class="out-title">requests</i><i class="in-title">responses</i></span>
      <span class="stop here">Hermaion</span>
      <span class="wires"><i class="out-title">requests</i><i class="in-title">responses</i></span>
      <span class="stop">The website</span>
    </div>
  </header>

  <section>
    <h2>First steps</h2>
    <ol class="steps">
      {#each STEPS as id, i (id)}
        {const done = $derived(steps.done.includes(id))}
        <li class={[{ done, current: id === current }]}>
          <details open={id === current}>
            <summary><span class="n" aria-hidden="true">{done ? '✓' : i + 1}</span>{TITLES[id]}{#if done}<span class="said">done</span>{/if}</summary>
            <div class="body">
              {#if id === 'browse'}
                <p>Hermaion opens a separate browser that is already set up. All it does passes through here.</p>
                <OpenBrowser />
              {:else if id === 'read'}
                <p>Click around in that browser. Then open History and select a row: the request is what the browser asked, the response is what the site answered.</p>
                <button class="btn primary" onclick={() => go('history')}>Go to History</button>
              {:else if id === 'resend'}
                <p>In History, select a request and choose <b>Send to Repeater</b>. Change something and press <b>Send</b>.</p>
                <p><b>Find your first security hole in the lab.</b> Log in as <code>alice</code> with the password <code>wonderland</code>, and on the account page open <b>My order</b>. Send that request to Repeater, change <code>1002</code> to <code>1001</code>, and send it. That order belongs to someone else.</p>
                <button class="btn primary" onclick={() => attempt(openLab('/login'))}>Open the lab's login page</button>
                <button class="btn" onclick={() => go('history')}>Go to History</button>
              {:else if id === 'hold'}
                <p>Turn intercept on and click a link in the browser. The page waits, because its request is held here. Change it if you like, then press <b>Forward</b>.</p>
                <p>Turn intercept off afterwards, or every page will wait for you.</p>
                <button class="btn primary" onclick={() => { if (!held.state.enabled) setIntercept({ enabled: true }); go('intercept'); }}>Turn intercept on</button>
              {:else}
                <p>In History, select a request and choose <b>Send to Intruder</b>. Select a value in it and press <b>Mark selection</b>, add the values to try, and start. The answer that looks different is the interesting one.</p>
                <p><b>In the lab:</b> take the order request again, mark <code>1002</code>, fill the list with the numbers 1000 to 1010, and see which orders exist.</p>
                <button class="btn primary" onclick={() => go('history')}>Go to History</button>
              {/if}
            </div>
          </details>
        </li>
      {/each}
    </ol>
    {#if !current}<p class="all" role="status">You know the main tools now. The course below shows what to look for. <button class="btn plain" onclick={restart}>Start over</button></p>{/if}
  </section>

  <div class="side">
    <section>
      <h2>What do you want to do?</h2>
      <ul class="tools">
        {#each TOOLS as [want, id, name] (id)}
          <li><button onclick={() => go(id)}><span>{want}</span><b>{name}</b></button></li>
        {/each}
      </ul>
    </section>
    <section>
      <h2>Learn the OWASP Top 10</h2>
      <p>Ten lessons on the most serious web security problems. In each one you break something in the lab, then see how to repair it.</p>
      <button class="btn" onclick={() => attempt(openLab('/learn'))}>Open the course</button>
    </section>
  </div>
</div>

<style>
  .page { height: 100%; overflow: auto; padding: 22px 28px 32px; display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); gap: 8px 44px; align-content: start; max-width: 1180px; font-size: 14px; }
  header { grid-column: 1 / -1; }
  h1 { font-size: 24px; line-height: 1.2; margin: 0 0 14px; font-weight: 800; }
  h2 { font-size: 15px; margin: 14px 0 8px; }
  p { margin: 0 0 10px; max-width: 62ch; line-height: 1.45; }
  code { font: 13px var(--mono); }
  .path { display: flex; align-items: center; max-width: 720px; }
  .stop { padding: 8px 14px; border: 1px solid var(--line); border-radius: 6px; background: var(--panel); white-space: nowrap; }
  .here { border-color: var(--text); font-weight: 800; }
  .wires { flex: 1; display: grid; padding: 0 8px; font-size: 12px; text-align: center; min-width: 90px; }
  .wires i { font-style: normal; position: relative; padding: 0 0 5px; }
  .wires i::after { content: ''; position: absolute; left: 0; right: 0; bottom: 2px; height: 2px; background: currentColor; }
  .wires i::before { content: ''; position: absolute; bottom: -1px; border: 4px solid transparent; }
  .wires .out-title::before { right: -4px; border-left-color: currentColor; }
  .wires .in-title::before { left: -4px; border-right-color: currentColor; }
  .steps, .tools { list-style: none; margin: 0; padding: 0; }
  .steps li { border-top: 1px solid var(--line); }
  .steps li:last-child { border-bottom: 1px solid var(--line); }
  summary { display: flex; align-items: center; gap: 10px; padding: 9px 4px; cursor: pointer; list-style: none; }
  .current summary { font-weight: 700; }
  .n { width: 22px; height: 22px; border-radius: 11px; border: 1px solid var(--dim); display: grid; place-items: center; font-size: 12px; flex: none; }
  .current .n { background: var(--out); border-color: var(--out); color: var(--bg); }
  .done .n { border-color: var(--ok); color: var(--ok); }
  .done summary, .said { color: var(--dim); }
  .said { font-size: 12px; }
  .body { padding: 0 4px 14px 36px; }
  .all { margin-top: 12px; }
  .tools button { display: flex; justify-content: space-between; gap: 16px; width: 100%; padding: 7px 4px; background: none; border: 0; border-top: 1px solid var(--line); text-align: left; cursor: pointer; }
  .tools button:hover { background: var(--panel); }
  .tools b { color: var(--focus); }
  @media (max-width: 900px) { .page { grid-template-columns: minmax(0, 1fr); } }
</style>
