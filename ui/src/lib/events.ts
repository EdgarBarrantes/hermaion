import type { ServerEvent } from './types';

/** 'full': Hermaion answers but takes no more subscribers. */
export type Connection = 'connecting' | 'open' | 'closed' | 'full';

/** A connection that lasted this long was a good one, and the next retry is quick again. */
const STABLE_MS = 10_000;
/** How long to wait before asking again for a place that was refused. */
export const FULL_RETRY_MS = 10_000;
/** Close code of a socket Hermaion accepted only to say that it has too many. */
const CLOSE_FULL = 4009;
/** A socket asked for after that one counts as open once it has lasted this long. */
const CONFIRM_MS = 500;

/**
 * Events socket with reconnect. Messages are queued and handed over in one batch per
 * animation frame (or per 200 ms in a hidden tab) so a busy page costs one render.
 *
 * Every reconnect resyncs, which covers the close code 4008 (too slow, events were lost).
 * With too many subscribers Hermaion accepts the socket and closes it with 4009. A browser is
 * not told the status of a refused handshake, so an older way of saying the same (503) is
 * still recognised by what is left: the socket is refused while the API answers.
 */
export function connectEvents(handlers: {
  batch: (events: ServerEvent[]) => void;
  state: (s: Connection) => void;
  resync: () => void;
}): () => void {
  let socket: WebSocket | null = null;
  let delay = 500;
  /** Events may have been missed: a connection was lost, or an attempt failed. */
  let missed = false;
  let refusals = 0;
  /** The last socket was closed for being one too many. */
  let crowded = false;
  let confirm: ReturnType<typeof setTimeout>;
  let stopped = false;
  let queue: ServerEvent[] = [];
  let scheduled = false;
  let retry: ReturnType<typeof setTimeout>;

  const flush = () => {
    if (!scheduled) return;
    scheduled = false;
    const batch = queue;
    queue = [];
    if (batch.length) handlers.batch(batch);
  };

  const again = (ms: number) => (retry = setTimeout(open, ms));

  const open = () => {
    if (refusals < 2 && !crowded) handlers.state('connecting');
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    socket = new WebSocket(`${proto}//${location.host}/api/events`);
    let since = 0;
    let up = false;
    const opened = () => {
      if (up) return;
      up = true;
      clearTimeout(confirm);
      crowded = false;
      handlers.state('open');
      if (missed) handlers.resync();
      missed = false;
    };
    socket.onopen = () => {
      since = Date.now();
      refusals = 0;
      // After a 4009 the next one is likely the same: not live until it has stayed a moment.
      if (crowded) confirm = setTimeout(opened, CONFIRM_MS);
      else opened();
    };
    socket.onmessage = (m) => {
      if (since) opened();
      try {
        queue.push(JSON.parse(m.data));
      } catch {
        return;
      }
      if (!scheduled) {
        scheduled = true;
        if (document.hidden) setTimeout(flush, 200);
        else requestAnimationFrame(flush);
        // requestAnimationFrame stops if the tab is hidden right after scheduling.
        setTimeout(flush, 500);
      }
    };
    socket.onclose = async (e) => {
      clearTimeout(confirm);
      if (stopped) return;
      missed = true;
      if (e.code === CLOSE_FULL) {
        crowded = true;
        handlers.state('full');
        again(FULL_RETRY_MS);
        return;
      }
      crowded = false;
      if (since && Date.now() - since >= STABLE_MS) delay = 500;
      // Once may be bad timing while Hermaion starts, so the second refusal in a row counts.
      const refused = !since && (await answers());
      if (stopped) return;
      refusals = refused ? refusals + 1 : 0;
      if (refusals >= 2) {
        handlers.state('full');
        again(FULL_RETRY_MS);
        return;
      }
      handlers.state('closed');
      again(delay);
      delay = Math.min(delay * 2, 5000);
    };
  };
  const answers = () =>
    fetch('/api/status', { headers: { 'X-Hermaion': '1' } }).then(
      (r) => r.ok,
      () => false,
    );
  open();
  return () => {
    stopped = true;
    clearTimeout(retry);
    clearTimeout(confirm);
    socket?.close();
  };
}
