<script lang="ts">
  // The real editor component beside a read-only one, without the rest of the app around them.
  import { b64ToBytes, bytesToB64 } from '../src/lib/bytes';
  import { fromEditable, toEditable } from '../src/lib/http';
  import CodeEditor from '../src/components/CodeEditor.svelte';

  let round = $state(0);
  let text = $state('');
  let shown = $state('');
  Object.assign(window, {
    bench: {
      load(b64: string) {
        text = shown = toEditable(b64ToBytes(b64)).text;
        round++;
      },
      saved: () => bytesToB64(fromEditable({ text })),
    },
  });
</script>

{#key round}
  <div class="half"><CodeEditor value={text} onchange={(v) => (text = v)} label="Editor" /></div>
  <div class="half right"><CodeEditor value={shown} readonly ends label="Viewer" /></div>
{/key}

<style>
  .half { position: fixed; inset: 0 50% 0 0; }
  .right { inset: 0 0 0 50%; }
</style>
