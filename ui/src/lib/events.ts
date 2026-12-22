import type { ServerEvent } from './types';

/**
 * Events socket with reconnect. Messages are queued and handed over in one batch per
 * animation frame (or per 200 ms in a hidden tab) so a busy page costs one render.
 */
export function connectEvents(handlers: {
  batch: (events: ServerEvent[]) => void;
  state: (s: 'connecting' | 'open' | 'closed') => void;
  resync: () => void;
}): () => void {
  let socket: WebSocket | null = null;
  let delay = 500;
  let everOpen = false;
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

  const open = () => {
    handlers.state('connecting');
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    socket = new WebSocket(`${proto}//${location.host}/api/events`);
    socket.onopen = () => {
      delay = 500;
      handlers.state('open');
      if (everOpen) handlers.resync();
      everOpen = true;
    };
    socket.onmessage = (m) => {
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
    socket.onclose = () => {
      if (stopped) return;
      handlers.state('closed');
      retry = setTimeout(open, delay);
      delay = Math.min(delay * 2, 5000);
    };
  };
  open();
  return () => {
    stopped = true;
    clearTimeout(retry);
    socket?.close();
  };
}
