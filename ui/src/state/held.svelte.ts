// The edits made to held messages, and releasing them. The Intercept screen and the command
// palette both go through here, so an edit is never left behind.
import { api } from '../lib/api';
import { bytesToB64 } from '../lib/bytes';
import { chunksMissing, fromEditable, messageBytes, reframe, removeHeader, toEditable, updateContentLength, wasDecoded, type EditableMessage } from '../lib/http';
import type { HeldItem } from '../lib/types';
import { app, attempt, dequeue, held, loadIntercept } from './app.svelte';
import { Drafts, forwardAll } from './intercept';
import { mark } from './steps.svelte';

/** Edits are kept per held message until it leaves the queue. */
export const drafts = new Drafts<EditableMessage>();
export const options = $state({ updateLength: true });

/** What to forward for a held message: its edited bytes, or nothing to send it as it is. */
export function heldOutput(it: HeldItem): string | undefined {
  const draft = drafts.get(it);
  if (!draft) return undefined;
  const { message } = drafts.item(it.id)!;
  const original = messageBytes(message).raw;
  if (draft.text === toEditable(original).text) return undefined;
  let bytes = fromEditable(draft);
  // The editor holds the decompressed body, so it is sent as plain text.
  if (wasDecoded(message)) bytes = removeHeader(bytes, 'content-encoding');
  // The proxy took the chunks off the body it received, and what is sent back is used as given.
  if (options.updateLength) bytes = updateContentLength(chunksMissing(original) ? reframe(bytes) : bytes);
  return bytesToB64(bytes);
}

function gone(id: number) {
  drafts.delete(id);
  dequeue(id);
}

let busy = false;
/** One release at a time: two could send a message twice, or an edit after its original. */
async function alone(work: () => Promise<unknown>) {
  if (busy) return;
  busy = true;
  try {
    // The events say what left the queue. Without them, or after a refusal, it is read again.
    if (!(await work()) || app.connection !== 'open') await loadIntercept();
  } finally {
    busy = false;
  }
}

export const release = (it: HeldItem, kind: 'forward' | 'drop') =>
  alone(async () => {
    // Inside an async function, so an edit that cannot be encoded is shown like any error.
    const run = async () => (kind === 'forward' ? api.forward(it.id, heldOutput(it)) : api.drop(it.id));
    const done = await attempt(run());
    if (done) {
      gone(it.id);
      mark('hold');
    }
    return done;
  });

export const forwardEverything = () =>
  alone(async () => {
    // Without the queue the edited ones are not known, and would go out as they arrived.
    if (!held.known) await loadIntercept();
    if (!held.known) return;
    const done = await attempt(forwardAll(held.state.queue, heldOutput, api, gone));
    if (done) drafts.clear();
    return done;
  });
