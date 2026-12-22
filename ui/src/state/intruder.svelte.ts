import { api } from '../lib/api';
import { bytesToB64 } from '../lib/bytes';
import { authority, copyToSend, fromEditable, toEditable, type EditableMessage } from '../lib/http';
import { countLines, numberRange, parsePositions, requestCountOf, setsNeeded, templateBytes, type Transform } from '../lib/intruder';
import { offload } from '../lib/offload';
import type { Attack, AttackMode, AttackResult, ServerEvent, Target } from '../lib/types';
import { attempt, go, listen, toast } from './app.svelte';
import { requestForEditing } from './repeater.svelte';

export type PayloadSet = { text: string; transforms: Transform[] };
const emptySet = (): PayloadSet => ({ text: '', transforms: [] });

export const intr = $state({
  name: 'Attack 1',
  target: { scheme: 'https', host: 'target.lab', port: 443 } as Target,
  template: { text: 'POST /login HTTP/1.1\r\nHost: target.lab\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 0\r\n\r\nusername=§admin§&password=§secret§' } as EditableMessage,
  rev: 0,
  mode: 'sniper' as AttackMode,
  sets: [emptySet()] as PayloadSet[],
  concurrency: 5,
  delay: 0,
  updateLength: true,
  attacks: [] as Attack[],
  current: null as number | null,
  resultsVersion: 0,
  /** Which page of the selected attack's results is held. */
  page: 0,
  /** Bumped when the held results are replaced, not extended. */
  epoch: 0,
});

/** Bounds: how many results of an attack are held at once. */
export const limits = { page: 100_000 };

/** One page of the selected attack's results, in arrival order. Not reactive; watch resultsVersion. */
export const results: AttackResult[] = [];
const seen = new Set<number>();

// Typing in the template must not walk through every payload again.
const counted: { text: string; lines: number }[] = [];
function sizeOf(i: number): number {
  const text = intr.sets[i]?.text ?? '';
  if (counted[i]?.text !== text) counted[i] = { text, lines: countLines(text) };
  return counted[i].lines;
}

/** How many requests the attack would send. Transforms do not change the number. */
export function plannedCount(positions = parsePositions(intr.template.text).positions.length): number {
  return requestCountOf(intr.mode, positions, Array.from({ length: setsNeeded(intr.mode, positions) }, (_, i) => sizeOf(i)));
}

const builder = offload();

export function setAt(i: number): PayloadSet {
  while (intr.sets.length <= i) intr.sets.push(emptySet());
  return intr.sets[i];
}

export const numbers = (from: number, to: number, step: number, pad: number) => numberRange(from, to, step, pad, 200_000);

export async function sendToIntruder(flowId: number) {
  const d = await attempt(api.flow(flowId));
  if (!d) return;
  intr.target = { scheme: d.scheme, host: d.host, port: d.port };
  intr.template = toEditable(copyToSend(d.source, requestForEditing(d)));
  intr.rev++;
  intr.name = `${d.method} ${d.path.split('?')[0]}`.slice(0, 40);
  go('intruder');
}

export async function startAttack() {
  const positions = parsePositions(intr.template.text);
  if (positions.unmatched) return toast('One § marker has no partner. Markers come in pairs.', true);
  const count = plannedCount(positions.positions.length);
  if (!count) return toast(positions.positions.length ? 'Every payload set needs at least one payload.' : 'Mark at least one position in the template first.', true);
  if (count > 1_000_000) return toast(`That is ${count.toLocaleString()} requests. Use smaller payload sets.`, true);
  const wanted = Array.from({ length: setsNeeded(intr.mode, positions.positions.length) }, (_, i) => $state.snapshot(intr.sets[i] ?? emptySet()));
  const spec = {
    target: $state.snapshot(intr.target),
    template_b64: bytesToB64(templateBytes(intr.template)),
    mode: intr.mode,
  };
  const sets = await attempt(builder.run({ op: 'payloads', sets: wanted }));
  if (!sets) return;
  const attack = await attempt(api.startAttack({
    name: intr.name || `${intr.target.host} attack`,
    ...spec,
    payload_sets: sets,
    concurrency: Math.min(50, Math.max(1, Math.round(intr.concurrency) || 5)),
    delay_ms: Math.max(0, Math.round(intr.delay) || 0),
    update_content_length: intr.updateLength,
  }));
  if (!attack) return;
  upsertAttack(attack);
  await select(attack.id);
}

/** Ids of deleted attacks, with when each was made: events for them may still be queued. */
const deleted = new Map<number, number>();

function upsertAttack(a: Attack) {
  if (deleted.get(a.id) === a.created) return;
  const i = intr.attacks.findIndex((x) => x.id === a.id);
  if (i < 0) intr.attacks.push(a);
  // A late reply must not move the counter backwards.
  else if (a.sent >= intr.attacks[i].sent) intr.attacks[i] = a;
}

function addResults(list: AttackResult[]) {
  let added = false;
  const after = intr.page * limits.page;
  for (const r of list) {
    if (seen.has(r.n) || r.n <= after || r.n > after + limits.page) continue;
    seen.add(r.n);
    results.push(r);
    added = true;
  }
  if (added) intr.resultsVersion++;
}

export async function select(id: number | null, page = 0) {
  intr.current = id;
  intr.page = page;
  intr.epoch++;
  results.length = 0;
  seen.clear();
  intr.resultsVersion++;
  if (id !== null) await fetchResults(id);
}

export const showPage = (page: number) => select(intr.current, page);

async function fetchResults(id: number) {
  const epoch = intr.epoch;
  let after = intr.page * limits.page;
  const end = after + limits.page;
  for (;;) {
    const res = await attempt(api.results(id, after));
    if (!res || intr.epoch !== epoch) return;
    upsertAttack(res.attack);
    addResults(res.results);
    if (res.results.length < 1000) return;
    after = res.results[res.results.length - 1].n;
    if (after >= end) return;
  }
}

export async function loadAttacks() {
  const list = await attempt(api.attacks());
  if (!list) return;
  intr.attacks = list;
  intr.name = `Attack ${list.length + 1}`;
  const pick = list.find((a) => a.id === intr.current) ?? list.at(-1);
  if (pick) await select(pick.id);
}

export async function act(action: 'pause' | 'resume' | 'stop') {
  if (intr.current === null) return;
  const a = await attempt(api.attackAction(intr.current, action));
  if (a) upsertAttack(a);
}

export async function removeAttack(id: number) {
  const made = intr.attacks.find((a) => a.id === id)?.created;
  if (!(await attempt(api.deleteAttack(id)))) return;
  if (made !== undefined) deleted.set(id, made);
  intr.attacks = intr.attacks.filter((a) => a.id !== id);
  if (intr.current === id) await select(intr.attacks.at(-1)?.id ?? null);
}

export function setTargetHost(host: string) {
  const old = authority(intr.target);
  intr.target.host = host;
  intr.template.text = intr.template.text.replace(/(\nHost:[ \t]*)([^\r\n]*)/i, (line, name, value) => (value === old ? name + authority(intr.target) : line));
  intr.rev++;
}

export const templateB64 = () => bytesToB64(fromEditable(intr.template));

listen({
  events: (batch: ServerEvent[]) => {
    const fresh: AttackResult[] = [];
    for (const e of batch) {
      if (e.type !== 'intruder.progress') continue;
      upsertAttack(e.attack);
      if (e.result && e.attack.id === intr.current) fresh.push(e.result);
    }
    if (fresh.length) addResults(fresh);
  },
  resync: loadAttacks,
});
