// One background worker per caller. A new job replaces the one still running, so stale work
// does not queue up behind itself.
import { run, type Job, type Result } from './jobs';

export function offload() {
  let worker: Worker | null = null;
  let busy = false;
  const stop = () => {
    worker?.terminate();
    worker = null;
    busy = false;
  };
  return {
    stop,
    run<J extends Job>(job: J): Promise<Result<J>> {
      if (typeof Worker === 'undefined') return run(job);
      if (busy) stop();
      const w = (worker ??= new Worker(new URL('./worker.ts', import.meta.url), { type: 'module' }));
      busy = true;
      return new Promise((resolve, reject) => {
        w.onmessage = (e: MessageEvent<{ ok?: Result<J>; error?: string }>) => {
          busy = false;
          if (e.data.error !== undefined) reject(new Error(e.data.error));
          else resolve(e.data.ok!);
        };
        w.onerror = (e) => {
          stop();
          reject(new Error(e.message || 'The background task failed.'));
        };
        w.postMessage(job);
      });
    },
  };
}
