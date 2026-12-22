<script lang="ts">
  import { api } from '../lib/api';
  import { duration, size, time } from '../lib/format';
  import { FrameList } from '../state/frames';
  import type { FlowDetail, WsMessage } from '../lib/types';
  import { attempt, listen } from '../state/app.svelte';
  import MessageView from './MessageView.svelte';
  import Split from './Split.svelte';
  import WsFrames from './WsFrames.svelte';

  /** Loads one flow by id and shows request and response. */
  let { flowId, rev = 0, id, dir = 'row', empty = 'Select a request to read it.' }: { flowId: number | null; rev?: number; id: string; dir?: 'row' | 'column'; empty?: string } = $props();

  let detail = $state.raw<FlowDetail | null>(null);
  let error = $state('');
  let frames = $state.raw<WsMessage[]>([]);
  let moreFrames = $state(false);
  let loadingFrames = $state(false);
  /** Bumped after a reconnect: whatever happened meanwhile sent no events here. */
  let resyncs = $state(0);
  let list: { id: number; items: FrameList } | null = null;

  function framesOf(flow: number) {
    if (list?.id === flow) return list.items;
    const items: FrameList = new FrameList(
      async (after, limit) => (await api.wsMessages(flow, after || undefined, limit)).messages,
      () => {
        if (list?.items !== items) return;
        frames = [...items.frames];
        moreFrames = items.more;
      },
    );
    list = { id: flow, items };
    frames = [];
    moreFrames = false;
    return items;
  }

  async function loadMoreFrames() {
    if (!list) return;
    loadingFrames = true;
    await attempt(list.items.loadMore());
    loadingFrames = false;
  }

  $effect(() => {
    const target = flowId;
    rev;
    resyncs;
    if (target === null) {
      detail = null;
      error = '';
      return;
    }
    const ctl = new AbortController();
    // A short delay keeps arrow key browsing from requesting every row passed over.
    const timer = setTimeout(async () => {
      try {
        const d = await api.flow(target, ctl.signal);
        detail = d;
        error = '';
        if (d.is_websocket) await framesOf(target).sync();
      } catch (e) {
        if (ctl.signal.aborted) return;
        detail = null;
        error = e instanceof Error ? e.message : String(e);
      }
    }, 60);
    return () => {
      clearTimeout(timer);
      ctl.abort();
    };
  });

  $effect(() =>
    listen({
      events: (batch) => {
        if (!list) return;
        const id = list.id;
        const fresh = batch.flatMap((e) => (e.type === 'ws.message' && e.message.flow_id === id ? [e.message] : []));
        if (fresh.length) list.items.live(fresh);
      },
      resync: () => resyncs++,
    }),
  );

  const meta = $derived.by(() => {
    if (!detail) return '';
    const tls = detail.tls ? `${detail.tls.version}${detail.tls.verified ? '' : ' (certificate not verified)'}` : 'no TLS';
    return [time(detail.ts), duration(detail.duration_ms), size(detail.resp_len), detail.remote_addr, tls].filter(Boolean).join('   ');
  });
</script>

{#if flowId === null}
  <p class="empty">{empty}</p>
{:else if error}
  <p class="empty error">{error}</p>
{:else}
  <Split {id} {dir}>
    {#snippet a()}<MessageView side="request" message={detail?.request ?? null} original={detail?.original_request ?? null} empty="Loading" />{/snippet}
    {#snippet b()}
      {#if detail?.is_websocket}
        <div class="col">
          {#if moreFrames}
            <div class="note">Showing the first {frames.length.toLocaleString()} frames. <button class="btn" disabled={loadingFrames} onclick={loadMoreFrames}>Load more</button></div>
          {/if}
          <div class="fill"><WsFrames {frames} /></div>
        </div>
      {:else}
        <MessageView side="response" message={detail?.response ?? null} original={detail?.original_response ?? null} extra={meta} empty={detail ? (detail.error ?? 'Waiting for the response.') : 'Loading'} />
      {/if}
    {/snippet}
  </Split>
{/if}

<style>
  .note { background: var(--raise); padding: 3px 8px; font-size: 12px; display: flex; gap: 8px; align-items: center; }
</style>
