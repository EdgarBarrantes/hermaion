// The heavy transforms, as plain data in and out so they can cross into a worker.
import { decodeText, isBinary, utf8 } from './bytes';
import { hexEncode, STEPS } from './codec';
import { DIFF_MAX, diffLines, diffWords, type DiffOp } from './diff';
import { linesOf, transformPayload, type Transform } from './intruder';
import { formatBody } from './pretty';

export type StepOutput = { text: string; bytes: number; error: string; binary: boolean };
export type Job =
  | { op: 'format'; text: string; type: string }
  | { op: 'diff'; a: string; b: string; by: 'lines' | 'words' }
  | { op: 'chain'; source: string; steps: string[] }
  | { op: 'payloads'; sets: { text: string; transforms: Transform[] }[] };
export type Result<J extends Job> = J extends { op: 'format' }
  ? ReturnType<typeof formatBody>
  : J extends { op: 'diff' }
    ? { ops: DiffOp[]; note: string }
    : J extends { op: 'payloads' }
      ? string[][]
      : StepOutput[];

/** Largest input of one decoder step, and how much of its result is shown. */
const STEP_MAX = 16 * 1024 * 1024;
const SHOWN = 200_000;

async function chain(source: string, ids: string[]): Promise<StepOutput[]> {
  let data = utf8(source);
  const out: StepOutput[] = [];
  for (const id of ids) {
    const step = STEPS.find((s) => s.id === id)!;
    try {
      if (data.length > STEP_MAX) throw new Error('The input of this step is over 16 MiB, too large for this page.');
      data = await step.run(data);
      const binary = isBinary(data);
      const shown = data.subarray(0, SHOWN);
      out.push({ text: binary ? hexEncode(shown).replace(/(..)/g, '$1 ') : decodeText(shown).text, bytes: data.length, error: '', binary });
    } catch (e) {
      // A broken step stops the chain; later steps would decode garbage.
      out.push({ text: '', bytes: 0, binary: false, error: e instanceof Error && e.message ? e.message : `${step.label} could not read this input.` });
      break;
    }
  }
  return out;
}

async function output(j: Job) {
  if (j.op === 'format') return formatBody(j.text, j.type);
  if (j.op === 'chain') return chain(j.source, j.steps);
  if (j.op === 'payloads') return j.sets.map(({ text, transforms }) => (transforms.length ? linesOf(text).map((l) => transformPayload(l, transforms)) : linesOf(text)));
  if (j.a.length > DIFF_MAX || j.b.length > DIFF_MAX) return { ops: [] as DiffOp[], note: 'Too large to compare: each text can be up to 2 MiB.' };
  return { ops: (j.by === 'lines' ? diffLines : diffWords)(j.a, j.b), note: '' };
}

export const run = <J extends Job>(job: J) => output(job) as Promise<Result<J>>;
