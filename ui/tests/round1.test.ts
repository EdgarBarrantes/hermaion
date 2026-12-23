// The pure parts of what the first round of testers asked for.
import { describe, expect, it } from 'vitest';
import { failureOf, noteOf } from '../src/lib/format';
import { parseHostFilter } from '../src/lib/hostfilter';
import { applyChanges, requestLineProblem } from '../src/lib/requestline';
import { apply, compose, diff, isEmpty, reverse, sameScope } from '../src/lib/scope';
import { flowMatches } from '../src/lib/flowstore';
import { decodeWire, encodeWire } from '../src/lib/bytes';
import type { Flow, Scope, ScopeRule } from '../src/lib/types';

const rule = (host: string): ScopeRule => ({ enabled: true, scheme: 'any', host, port: null, path_prefix: '' });
const scope = (include: string[], exclude: string[] = []): Scope => ({ include: include.map(rule), exclude: exclude.map(rule) });
const hosts = (s: Scope) => s.include.map((r) => r.host);

describe('putting scope changes together', () => {
  it('keeps what was not saved on top of what came in', () => {
    const [base, draft, server] = [scope(['a', 'b']), scope(['a', 'mine']), scope(['a', 'b', 'theirs'])];
    expect(hosts(apply(draft, diff(base, server)))).toEqual(['a', 'mine', 'theirs']);
  });
  it('tells the two lists apart, and order is no change', () => {
    expect(sameScope(scope(['a', 'b']), scope(['b', 'a']))).toBe(true);
    expect(sameScope(scope(['a']), scope([], ['a']))).toBe(false);
  });
  it('a change taken back leaves nothing to show, and undo takes back only the change', () => {
    const [one, two] = [scope(['a']), scope(['a', 'x'])];
    expect(isEmpty(compose(diff(one, two), diff(two, one)))).toBe(true);
    expect(hosts(apply(scope(['a', 'x', 'later']), reverse(diff(one, two))))).toEqual(['a', 'later']);
  });
});

describe('the request line', () => {
  const line = (target: string) => `GET ${target} HTTP/1.1\r\nHost: a b\r\nX: é\r\n\r\nq= é`;
  it.each(['/plain?a=1%20b&c=~', '*', 'http://a.lab/x'])('%s is fine, whatever the headers and body hold', (target) => {
    expect(requestLineProblem(line(target))).toBeNull();
  });
  it('encodes exactly the bad bytes of the target', () => {
    const text = line("/a b?q=é\t\u{1F600}&r='<>" + decodeWire(new Uint8Array([0xff])));
    const p = requestLineProblem(text)!;
    const fixed = applyChanges(text, p.changes);
    expect(fixed).toBe(line("/a%20b?q=%C3%A9%09%F0%9F%98%80&r='<>%FF"));
    expect(new TextDecoder().decode(encodeWire(fixed))).toContain('Host: a b\r\nX: é');
  });
  it('says which kind, and offers nothing outside the target', () => {
    expect(requestLineProblem('GET /a b HTTP/1.1\r\n')!.message).toContain('a raw space');
    const p = requestLineProblem('G\u0001T /ok HTTP/1.1\r\n')!;
    expect([p.message.includes('control character'), p.changes]).toEqual([true, []]);
    expect(requestLineProblem('GET /a b')!.changes).toEqual([{ from: 6, to: 7, text: '%20' }]);
  });
});

describe('the host filter', () => {
  it.each([
    ['', '', null],
    ['shop.lab', 'shop.lab', null],
    ['127.0.0.1:44401', '127.0.0.1', 44401],
    [' https://shop.lab:8443/a/b?c#d ', 'shop.lab', 8443],
    ['http://user@shop.lab/', 'shop.lab', null],
    ['[::1]:8080', '::1', 8080],
    ['::1', '::1', null],
    ['shop.lab:', 'shop.lab', null],
  ])('%j', (typed, host, port) => {
    expect(parseHostFilter(typed)).toEqual({ host, port });
  });
});

describe('filters the server may not know', () => {
  const f = { host: 'A.lab', port: 8080, source: 'intruder', method: 'GET', status: 200, in_scope: true, mime: 'html' } as Flow;
  it('port, hidden source and hidden host', () => {
    expect(flowMatches(f, { port: 8080 })).toBe(true);
    expect(flowMatches(f, { port: 80 })).toBe(false);
    expect(flowMatches(f, { hide_source: 'intruder' })).toBe(false);
    expect(flowMatches(f, { hide_host: 'b.lab:80,a.lab:8080' })).toBe(false);
    expect(flowMatches(f, { hide_host: 'a.lab:80' })).toBe(true);
  });
});

it('a note is not a failure', () => {
  expect([noteOf('note: cut'), failureOf('note: cut'), noteOf('timed out'), failureOf('timed out')]).toEqual(['Note: cut', '', '', 'timed out']);
});
