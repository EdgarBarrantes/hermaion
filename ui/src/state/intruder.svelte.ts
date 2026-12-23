import { api, ApiError, type AttackSpec } from '../lib/api';
import { b64ToBytes, bytesToB64 } from '../lib/bytes';
import { authority, copyToSend, fromEditable, toEditable, type EditableMessage } from '../lib/http';
import { countLines, numberRange, requestCountOf, setsNeeded, type Transform } from '../lib/intruder';
import { offload } from '../lib/offload';
import { byteOffsets, fromByteOffsets, mapPositions, type Position } from '../lib/positions';
import type { Attack, AttackDetail, AttackMode, AttackResult, ServerEvent, Target } from '../lib/types';
import { ask, attempt, confirmIt, go, listen, project, toast } from './app.svelte';
import { requestForEditing } from './repeater.svelte';

export type PayloadSet = { text: string; transforms: Transform[] };
const emptySet = (): PayloadSet => ({ text: '', transforms: [] });

const EXAMPLE = 'POST /login HTTP/1.1\r\nHost: target.lab\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 0\r\n\r\nusername=admin&password=secret';
const exampleValue = (value: string) => ({ from: EXAMPLE.indexOf(value), to: EXAMPLE.indexOf(value) + value.length });

export const intr = $state({
  /** As typed. Empty: the attack is named after its request line. */
  name: '',
  target: { scheme: 'https', host: 'target.lab', port: 443 } as Target,
  template: { text: EXAMPLE } as EditableMessage,
  /** Ranges of the template text that payloads replace. */
  positions: [exampleValue('admin'), exampleValue('secret')] as Position[],
  /** Bumped when the template is replaced from outside the editor. */
  rev: 0,
  mode: 'sniper' as AttackMode,
  sets: [emptySet()] as PayloadSet[],
  concurrency: 5,
  delay: 0,
  updateLength: true,
  newConnection: false,
  /** Why the last start was refused for its target, and which target that was. */
  targetError: null as { text: string; target: string } | null,
  /** What the selected attack was started with, once it is read. */
  detail: null as AttackDetail | null,
  attacks: [] as Attack[],
  /** Names given here that the server could not take, by `id:created`. */
  names: {} as Record<string, string>,
  current: null as number | null,
  resultsVersion: 0,
  /** Which page of the selected attack's results is held. */
  page: 0,
  /** Bumped when the held results are replaced, not extended. */
  epoch: 0,
});

/** Bounds: how many results of an attack are held at once, and how many requests start unasked. */
export const limits = { page: 100_000, unconfirmed: 20_000 };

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
export function plannedCount(positions = intr.positions.length): number {
  return requestCountOf(intr.mode, positions, Array.from({ length: setsNeeded(intr.mode, positions) }, (_, i) => sizeOf(i)));
}

const builder = offload();

export function setAt(i: number): PayloadSet {
  while (intr.sets.length <= i) intr.sets.push(emptySet());
  return intr.sets[i];
}

export const numbers = (from: number, to: number, step: number, pad: number) => numberRange(from, to, step, pad, 200_000);

export async function sendToIntruder(flowId: number, { updateLength = true } = {}) {
  const d = await attempt(api.flow(flowId));
  if (!d) return;
  await restored;
  intr.updateLength = updateLength;
  intr.target = { scheme: d.scheme, host: d.host, port: d.port };
  intr.template = toEditable(copyToSend(d.source, requestForEditing(d)));
  intr.positions = [];
  intr.rev++;
  intr.name = '';
  go('intruder');
}

export const targetKey = (t: Target) => `${t.scheme} ${t.host} ${t.port}`;

/** The request line without its query, as in `POST /staff/login`. */
export function defaultName(): string {
  const text = intr.template.text;
  const lf = text.indexOf('\n');
  const [method, target = ''] = (lf < 0 ? text.slice(0, 200) : text.slice(0, Math.min(lf, 200))).replace(/\r$/, '').split(' ');
  return `${method} ${target.split('?')[0]}`.trim().slice(0, 60) || `${intr.target.host} attack`;
}
const nameKey = (a: Attack) => `${a.id}:${a.created}`;
export const nameOf = (a: Attack) => intr.names[nameKey(a)] ?? a.name;
/** A second attack of the same name gets a count, so the list can be told apart. */
function unused(name: string): string {
  const taken = new Set(intr.attacks.map(nameOf));
  // Counted on from the name without its count: repeating `x (2)` gives `x (3)`.
  const base = name.replace(/ \(\d+\)$/, '');
  let free = name;
  for (let n = 2; taken.has(free); n++) free = `${base} (${n})`;
  return free;
}

export async function renameAttack(a: Attack) {
  const name = (await ask('Name of this attack', nameOf(a)))?.trim();
  if (!name) return;
  try {
    const renamed = await api.renameAttack(a.id, name);
    delete intr.names[nameKey(a)];
    const held = intr.attacks.find((x) => x.id === a.id);
    if (held) held.name = renamed.name;
  } catch (e) {
    if (!(e instanceof ApiError && (e.status === 404 || e.status === 405))) return toast(e instanceof Error ? e.message : String(e), true);
    // This Hermaion cannot store it, so this browser does.
    intr.names[nameKey(a)] = name;
  }
  try {
    localStorage.setItem(`hermaion.attacknames.${await project}`, JSON.stringify(intr.names));
  } catch {
    // No room: the name lasts as long as the page.
  }
}

const confirmed = (count: number) => confirmIt(`This attack sends ${count.toLocaleString()} requests to ${intr.target.host}. Start it?`, `Send ${count.toLocaleString()} requests`);

/** Starts an attack of `count` requests. A refusal of the target stays beside its field. */
async function launch(spec: AttackSpec, count: number) {
  intr.targetError = null;
  let attack: Attack;
  try {
    attack = await api.startAttack(spec);
  } catch (e) {
    const text = e instanceof Error ? e.message : String(e);
    // A server with a lower limit than ours asks for the number too.
    if (e instanceof ApiError && e.status === 400 && /confirm_requests/.test(text) && !spec.confirm_requests) {
      if (await confirmed(count)) await launch({ ...spec, confirm_requests: count }, count);
      return;
    }
    // The wording of the backend's checks on a target (src/gate.rs).
    const aboutTarget = e instanceof ApiError && e.status === 400 && /target\.(host|port|scheme)|\(the target\)|own listeners/.test(text);
    if (aboutTarget) intr.targetError = { text, target: targetKey(spec.target) };
    else toast(text, true);
    return;
  }
  upsertAttack(attack);
  await select(attack.id);
}

export async function startAttack() {
  const count = plannedCount();
  const positions = intr.positions.length;
  if (!count) return toast(positions ? 'Every payload set needs at least one payload.' : 'Mark at least one position in the template first.', true);
  if (count > 1_000_000) return toast(`That is ${count.toLocaleString()} requests. Use smaller payload sets.`, true);
  const large = count > limits.unconfirmed;
  if (large && !(await confirmed(count))) return;
  const wanted = Array.from({ length: setsNeeded(intr.mode, positions) }, (_, i) => $state.snapshot(intr.sets[i] ?? emptySet()));
  // Read before the payloads are built, so that typing meanwhile cannot mix two templates.
  const spec = {
    target: $state.snapshot(intr.target),
    template_b64: bytesToB64(fromEditable(intr.template)),
    positions: byteOffsets(intr.template.text, intr.positions),
    mode: intr.mode,
  };
  const sets = await attempt(builder.run({ op: 'payloads', sets: wanted }));
  if (!sets) return;
  const spoken = intr.name.trim() || defaultName();
  await launch({
    ...(large ? { confirm_requests: count } : {}),
    name: unused(spoken),
    ...spec,
    payload_sets: sets,
    concurrency: Math.min(50, Math.max(1, Math.round(intr.concurrency) || 5)),
    delay_ms: Math.max(0, Math.round(intr.delay) || 0),
    update_content_length: intr.updateLength,
    new_connection_per_request: intr.newConnection,
  }, count);
}

/** Sends the selected attack again, exactly as it was. */
export async function repeatAttack() {
  const setup = intr.detail?.setup;
  const attack = intr.detail?.attack;
  if (!setup?.payload_sets || !attack) return;
  const count = intr.attacks.find((a) => a.id === attack.id)?.total ?? attack.total;
  const large = count > limits.unconfirmed;
  if (large && !(await confirmed(count))) return;
  const spec = { ...$state.snapshot(setup), payload_sets: $state.snapshot(setup.payload_sets)! };
  await launch({ ...spec, name: unused(spec.name), ...(large ? { confirm_requests: count } : {}) }, count);
}

/** Puts what the selected attack was started with back into the form, to be changed. */
export function loadSetup() {
  const setup = intr.detail?.setup;
  if (!setup) return;
  const { text, positions, moved } = fromByteOffsets(b64ToBytes(setup.template_b64), setup.positions);
  intr.target = { ...setup.target };
  intr.template = { text };
  // A name it was given by default follows the template again.
  intr.name = setup.name.replace(/ \(\d+\)$/, '') === defaultName() ? '' : setup.name;
  intr.positions = positions;
  intr.mode = setup.mode;
  intr.concurrency = setup.concurrency;
  intr.delay = setup.delay_ms;
  intr.updateLength = setup.update_content_length;
  intr.newConnection = setup.new_connection_per_request;
  intr.targetError = null;
  // A line each. Transforms were applied before they were stored.
  const lists = setup.payload_sets ?? [];
  intr.sets = lists.length ? lists.map((list) => ({ text: list.join('\n') + (list.at(-1) === '' ? '\n' : ''), transforms: [] })) : [emptySet()];
  intr.rev++;
  if (moved) toast('A position began or ended inside a line ending. It now takes the whole of it.', true);
  if (lists.some((list) => list.some((p) => /[\r\n]/.test(p)))) toast('Some payloads hold line breaks, which the list cannot show. Repeat sends them as they were.', true);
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
  if (intr.detail?.attack.id !== id) intr.detail = null;
  if (id !== null) await Promise.all([fetchResults(id), intr.detail ? null : fetchDetail(id)]);
}

export const showPage = (page: number) => select(intr.current, page);

async function fetchDetail(id: number) {
  const detail = await attempt(api.attack(id));
  if (detail && intr.current === id) intr.detail = detail;
}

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
  const found = /(\nHost:[ \t]*)([^\r\n]*)/i.exec(intr.template.text);
  if (found?.[2] === old) {
    const [from, value] = [found.index + found[1].length, authority(intr.target)];
    const text = intr.template.text.slice(0, from) + value + intr.template.text.slice(from + old.length);
    intr.positions = mapPositions(intr.positions, [{ from, to: from + old.length, insert: value.length }], text);
    intr.template.text = text;
  }
  intr.rev++;
}

// The draft of the form is kept in this browser, per project, so a reload loses nothing.
const DRAFT = ['name', 'target', 'template', 'positions', 'mode', 'sets', 'concurrency', 'delay', 'updateLength', 'newConnection'] as const;
const draft = () => Object.fromEntries(DRAFT.map((k) => [k, $state.snapshot(intr[k])])) as Pick<typeof intr, (typeof DRAFT)[number]>;
let draftKey = '';
let tooLarge = false;
let saving: ReturnType<typeof setTimeout> | undefined;

function keep() {
  clearTimeout(saving);
  if (!draftKey) return;
  const d = draft();
  try {
    localStorage.setItem(draftKey, JSON.stringify(d));
  } catch {
    try {
      localStorage.setItem(draftKey, JSON.stringify({ ...d, sets: d.sets.map((s) => ({ ...s, text: '' })) }));
    } catch {
      // Not even that fits.
    }
    if (!tooLarge) toast('The payload lists are too large to keep across a reload.', true);
    tooLarge = true;
  }
}

function read<T>(key: string): T | null {
  try {
    return JSON.parse(localStorage.getItem(key) ?? 'null');
  } catch {
    return null;
  }
}

/** Done once the kept draft is in the form. */
export const restored: Promise<void> = project.then((name) => {
  draftKey = `hermaion.intruder.${name}`;
  intr.names = read<Record<string, string>>(`hermaion.attacknames.${name}`) ?? {};
  const kept = read<ReturnType<typeof draft>>(draftKey);
  if (kept && typeof kept.template?.text === 'string' && Array.isArray(kept.positions) && Array.isArray(kept.sets)) {
    Object.assign(intr, Object.fromEntries(DRAFT.filter((k) => kept[k] !== undefined).map((k) => [k, kept[k]])));
    intr.rev++;
  }
  $effect.root(() => {
    $effect(() => {
      // Read now, so a change of any of them schedules a save; written once typing pauses.
      draft();
      clearTimeout(saving);
      saving = setTimeout(keep, 300);
    });
  });
});
addEventListener('pagehide', keep);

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
