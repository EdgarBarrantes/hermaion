// Runs the transforms that can take long on large input, off the page's thread.
import { run, type Job } from './jobs';

self.onmessage = async (e: MessageEvent<Job>) => {
  try {
    self.postMessage({ ok: await run(e.data) });
  } catch (err) {
    self.postMessage({ error: err instanceof Error ? err.message : String(err) });
  }
};
