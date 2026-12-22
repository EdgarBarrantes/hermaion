// One background worker per caller. A new job replaces the one still running, so stale work
// does not queue up behind itself.
import { run, type Job, type Result } from './jobs';

/** No job should come near this; one that does is stuck. */
export const JOB_TIMEOUT = 30_000;

export function offload() {
  let worker: Worker | null = null;
  let busy = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const stop = () => {
    clearTimeout(timer);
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
        // A dead or stuck worker is thrown away, so the next job starts a new one.
        const fail = (why: string) => {
          stop();
          reject(new Error(why));
        };
        timer = setTimeout(() => fail('The background task took too long and was stopped.'), JOB_TIMEOUT);
        w.onmessage = (e: MessageEvent<{ ok?: Result<J>; error?: string }>) => {
          clearTimeout(timer);
          busy = false;
          if (e.data.error !== undefined) reject(new Error(e.data.error));
          else resolve(e.data.ok!);
        };
        w.onerror = (e) => fail(e.message || 'The background task failed.');
        w.onmessageerror = () => fail('The background task failed.');
        w.postMessage(job);
      });
    },
  };
}
