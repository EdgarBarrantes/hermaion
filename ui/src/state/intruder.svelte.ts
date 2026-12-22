import { api } from '../lib/api';
import { bytesToB64 } from '../lib/bytes';
import { authority, fromEditable, toEditable, type EditableMessage } from '../lib/http';
import { numberRange, requestCount, parsePositions, setsNeeded, templateBytes, transformPayload, type Transform } from '../lib/intruder';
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
});

/** Results of the selected attack, in arrival order. Not reactive; watch resultsVersion. */
export const results: AttackResult[] = [];
const seen = new Set<number>();

export function payloads(mode: AttackMode, positions: number): string[][] {
  return Array.from({ length: setsNeeded(mode, positions) }, (_, i) => {
    const set = intr.sets[i] ?? emptySet();
    const lines = set.text.split('\n').map((l) => l.replace(/\r$/, ''));
    if (lines.at(-1) === '') lines.pop();
    return set.transforms.length ? lines.map((l) => transformPayload(l, set.transforms)) : lines;
  });
}

export function plannedCount(): number {
  const positions = parsePositions(intr.template.text).positions.length;
  return requestCount(intr.mode, positions, payloads(intr.mode, positions));
}

export function setAt(i: number): PayloadSet {
  while (intr.sets.length <= i) intr.sets.push(emptySet());
  return intr.sets[i];
}

export const numbers = (from: number, to: number, step: number, pad: number) => numberRange(from, to, step, pad, 200_000);

export async function sendToIntruder(flowId: number) {
  const d = await attempt(api.flow(flowId));
  if (!d) return;
  intr.target = { scheme: d.scheme, host: d.host, port: d.port };
  intr.template = toEditable(requestForEditing(d));
  intr.rev++;
  intr.name = `${d.method} ${d.path.split('?')[0]}`.slice(0, 40);
  go('intruder');
}

export async function startAttack() {
  const positions = parsePositions(intr.template.text);
  if (positions.unmatched) return toast('One § marker has no partner. Markers come in pairs.', true);
  const sets = payloads(intr.mode, positions.positions.length);
  const count = requestCount(intr.mode, positions.positions.length, sets);
  if (!count) return toast(positions.positions.length ? 'Every payload set needs at least one payload.' : 'Mark at least one position in the template first.', true);
  if (count > 1_000_000) return toast(`That is ${count.toLocaleString()} requests. Use smaller payload sets.`, true);
  const attack = await attempt(api.startAttack({
    name: intr.name || `${intr.target.host} attack`,
    target: $state.snapshot(intr.target),
    template_b64: bytesToB64(templateBytes(intr.template)),
    mode: intr.mode,
    payload_sets: sets,
    concurrency: Math.min(50, Math.max(1, Math.round(intr.concurrency) || 5)),
    delay_ms: Math.max(0, Math.round(intr.delay) || 0),
    update_content_length: intr.updateLength,
  }));
  if (!attack) return;
  upsertAttack(attack);
  await select(attack.id);
}

function upsertAttack(a: Attack) {
  const i = intr.attacks.findIndex((x) => x.id === a.id);
  if (i < 0) intr.attacks.push(a);
  // A late reply must not move the counter backwards.
  else if (a.sent >= intr.attacks[i].sent) intr.attacks[i] = a;
}

function addResults(list: AttackResult[]) {
  let added = false;
  for (const r of list) {
    if (seen.has(r.n)) continue;
    seen.add(r.n);
    results.push(r);
    added = true;
  }
  if (added) intr.resultsVersion++;
}

export async function select(id: number | null) {
  intr.current = id;
  results.length = 0;
  seen.clear();
  intr.resultsVersion++;
  if (id !== null) await fetchResults(id);
}

async function fetchResults(id: number) {
  let after = 0;
  for (;;) {
    const res = await attempt(api.results(id, after));
    if (!res || intr.current !== id) return;
    upsertAttack(res.attack);
    addResults(res.results);
    if (res.results.length < 1000) return;
    after = res.results[res.results.length - 1].n;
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
  if (!(await attempt(api.deleteAttack(id)))) return;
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
