<script lang="ts">
  import { api } from '../lib/api';
  import { duration, size, time } from '../lib/format';
  import type { FlowDetail, WsMessage } from '../lib/types';
  import { listen } from '../state/app.svelte';
  import MessageView from './MessageView.svelte';
  import Split from './Split.svelte';
  import WsFrames from './WsFrames.svelte';

  /** Loads one flow by id and shows request and response. */
  let { flowId, rev = 0, id, dir = 'row', empty = 'Select a request to read it.' }: { flowId: number | null; rev?: number; id: string; dir?: 'row' | 'column'; empty?: string } = $props();

  let detail = $state.raw<FlowDetail | null>(null);
  let error = $state('');
  let frames = $state.raw<WsMessage[]>([]);

  $effect(() => {
    const target = flowId;
    rev;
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
        if (detail?.id !== d.id) frames = [];
        detail = d;
        error = '';
        if (d.is_websocket) {
          const res = await api.wsMessages(target);
          if (!ctl.signal.aborted) frames = res.messages;
        }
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
        if (!detail?.is_websocket) return;
        const fresh = batch.flatMap((e) => (e.type === 'ws.message' && e.message.flow_id === detail!.id ? [e.message] : []));
        if (fresh.length) frames = [...frames, ...fresh];
      },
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
        <WsFrames {frames} />
      {:else}
        <MessageView side="response" message={detail?.response ?? null} original={detail?.original_response ?? null} extra={meta} empty={detail ? (detail.error ?? 'Waiting for the response.') : 'Loading'} />
      {/if}
    {/snippet}
  </Split>
{/if}
