// Hostile traffic must not freeze the UI: every viewer transform, on the worst input we know.
import { describe, expect, it, vi } from 'vitest';
import { httpLanguage } from '../src/components/editor';
import { tooManyMarks } from '../src/components/wire';
import { utf8, bytesToLatin1 } from '../src/lib/bytes';
import { htmlDecode, STEPS, base64Decode } from '../src/lib/codec';
import { diffLines, diffWords } from '../src/lib/diff';
import { decodePrefix, formatBody, PRETTY_MAX, prettyForm, prettyJson, prettyMarkup, VIEW_MAX } from '../src/lib/pretty';

// Some inputs are 5 MB and run up to three times; the time limits are the assertions below.
vi.setConfig({ testTimeout: 60_000 });

const KB256 = 256 * 1024;
const MB5 = 5 * 1024 * 1024;
const rep = (p: string, n: number) => p.repeat(Math.ceil(n / p.length)).slice(0, n);

// Best of three, so a garbage collection left over from the test before does not count.
// Quadratic work is slow every time.
function within(ms: number, work: () => unknown) {
  let best = Infinity;
  for (let i = 0; i < 3 && best >= ms; i++) {
    const t = performance.now();
    work();
    best = Math.min(best, performance.now() - t);
  }
  expect(best).toBeLessThan(ms);
}

const PATTERNS = ['<', '<!--', '<script>', '<style', '<pre></pre ', '<a>', '<>', '</', '<a "', '> ', '<script></script ', '<textarea>x</textarea'];

describe('A hostile response can freeze the UI for minutes', () => {
  for (const p of PATTERNS) {
    const small = rep(p, KB256);
    const big = rep(p, MB5);
    // Linear work, but `<>` alone came to 433 ms on a loaded machine; the quadratic one took minutes.
    it(`markup ${JSON.stringify(p)} at 256 KiB under 600 ms`, () => within(600, () => prettyMarkup(small)));
    it(`markup ${JSON.stringify(p)} at 5 MB under 2 s, with and without the size ceiling`, () => {
      within(2000, () => prettyMarkup(big));
      within(2000, () => prettyMarkup(big, Infinity));
    });
  }
  const JSONS: [string, (n: number) => string][] = [
    ['unterminated string', (n) => '"' + rep('\\"', n)],
    ['many escapes', (n) => '["' + rep('\\\\', n & ~1) + '"]'],
    ['deep nesting', (n) => '['.repeat(n / 2) + ']'.repeat(n / 2)],
    ['many commas', (n) => '[' + rep('1,', n & ~1) + '1]'],
    ['open brackets', (n) => rep('[', n)],
  ];
  for (const [name, make] of JSONS) {
    it(`json ${name}`, () => {
      const small = make(KB256);
      const big = make(MB5);
      within(600, () => prettyJson(small));
      within(2000, () => prettyJson(big));
      within(2000, () => prettyJson(big, Infinity));
    });
  }
  it('form', () => {
    const big = rep('&', MB5);
    within(200, () => prettyForm(big.slice(0, KB256)));
    within(2000, () => prettyForm(big));
  });

  it('formats ordinary markup as before', () => {
    expect(prettyMarkup('<!DOCTYPE html><html><head><meta a="1"><SCRIPT>if (a<b) {}</SCRIPT ></head><body><!-- <x> --><p>hi<br/></p></body></html>')).toBe(
      ['<!DOCTYPE html>', '<html>', '  <head>', '    <meta a="1">', '    <SCRIPT>if (a<b) {}</SCRIPT >', '  </head>', '  <body>', '    <!-- <x> -->', '    <p>', '      hi', '      <br/>', '    </p>', '  </body>', '</html>'].join('\n'),
    );
  });
  it('gives up on formatting above the ceiling and says so', () => {
    expect(prettyMarkup(rep('<p>', PRETTY_MAX + 1))).toBeNull();
    const r = formatBody(rep('<p>', PRETTY_MAX + 1), 'text/html');
    expect(r.text.length).toBe(PRETTY_MAX + 1);
    expect(r.note).toMatch(/too large to format/i);
    // Output that would blow up (deep indentation) is refused too.
    expect(formatBody(rep('<a>', 1024 * 1024), 'text/html').note).toMatch(/too large to format/i);
    expect(VIEW_MAX).toBeGreaterThan(PRETTY_MAX);
  });
});

describe('Other slow paths on large input', () => {
  it('diffs two unrelated 5000 line texts in under 1.5 s', () => {
    const a = Array.from({ length: 5000 }, (_, i) => `a${i}`).join('\n');
    const b = Array.from({ length: 5000 }, (_, i) => `b${i}`).join('\n');
    let ops: ReturnType<typeof diffLines> = [];
    within(1500, () => (ops = diffLines(a, b)));
    expect(ops.length).toBe(10000);
  });
  it('diffs large word input in bounded time', () => {
    within(2000, () => diffWords(rep('ab cd. ', KB256), rep('ef gh! ', KB256)));
  });
  it('keeps diff results right with compact traces', () => {
    for (let seed = 1; seed < 200; seed++) {
      let x = seed;
      const next = () => (x = (x * 48271) % 2147483647);
      const make = () => Array.from({ length: next() % 12 }, () => 'abc'[next() % 3]).join('\n');
      const a = make();
      const b = make();
      const ops = diffLines(a, b);
      expect(ops.filter((o) => o.type !== 'add').map((o) => o.text).join('\n')).toBe(a);
      expect(ops.filter((o) => o.type !== 'del').map((o) => o.text).join('\n')).toBe(b);
    }
  });
  it('base64 with a long run of padding', () => within(200, () => expect(() => base64Decode(rep('=', KB256) + 'x')).toThrow()));
});

describe('Bodies over 256 KiB show UTF-8 as latin1 mojibake', () => {
  it('decodes a clipped slice as UTF-8, even cut inside a character', () => {
    const body = utf8('x' + 'é'.repeat(KB256));
    const text = decodePrefix(body.subarray(0, KB256));
    expect(text.startsWith('xéé')).toBe(true);
    expect(text.endsWith('é')).toBe(true);
  });
  it('still falls back to latin1 for other bytes', () => {
    expect(decodePrefix(Uint8Array.of(0x61, 0xff, 0x62))).toBe('aÿb');
  });
});

describe('Small ones: decoder', () => {
  const run = async (id: string, b: Uint8Array) => bytesToLatin1(await STEPS.find((s) => s.id === id)!.run(b as Uint8Array<ArrayBuffer>));
  it('&constructor; is not an entity', () => {
    expect(htmlDecode('&constructor; &toString; &__proto__;')).toBe('&constructor; &toString; &__proto__;');
  });
  it('HTML and Unicode steps keep non UTF-8 bytes', async () => {
    const raw = Uint8Array.of(0xff, 0x26, 0x6c, 0x74, 0x3b, 0xfe);
    expect(await run('html-dec', raw)).toBe('\xff<\xfe');
    expect(await run('html-enc', Uint8Array.of(0xff, 0x3c))).toBe('\xff&lt;');
    expect(await run('uni-dec', Uint8Array.of(0xff, 0x5c, 0x78, 0x34, 0x31))).toBe('\xffA');
    expect(await run('uni-enc', Uint8Array.of(0xff))).toBe('\\u00ff');
    expect(await run('uni-dec', utf8('\\ud83d\\ude00 &'))).toBe(bytesToLatin1(utf8('😀 &')));
    expect(await run('html-dec', utf8('é &copy; &#x1F600;'))).toBe(bytesToLatin1(utf8('é © 😀')));
  });
  it('stops a gzip bomb', async () => {
    const zipped = await STEPS.find((s) => s.id === 'gz-enc')!.run(new Uint8Array(40 * 1024 * 1024));
    await expect(run('gz-dec', zipped)).rejects.toThrow(/over 32 MiB/);
  });
});

describe('the highlighter on one long line', () => {
  for (const [name, unit] of [['unterminated quotes', '"\\'], ['single quotes', "'\\"], ['digits', '1'], ['dashed word', 'a-'], ['open comments', '<!--']]) {
    it(`${name} at 256 KiB under 200 ms`, () => {
      const doc = 'HTTP/1.1 200 OK\r\n\r\n' + rep(unit, KB256) + 'x';
      within(200, () => httpLanguage.parser.parse(doc));
    });
  }
});

describe('one badge per character must not freeze the editor', () => {
  it('gives up on marking above the ceiling, quickly', () => {
    for (const c of ['\r', '\x01', '\x7f', '\u200b', '\udcff']) expect(tooManyMarks(rep(c, KB256))).toBe(true);
    within(200, () => tooManyMarks(rep('a', MB5)));
  });
  it('keeps marking ordinary messages, however many CRLF lines they have', () => {
    expect(tooManyMarks(rep('line\r\n', MB5))).toBe(false);
    expect(tooManyMarks('a\rb\x01\r\n')).toBe(false);
  });
});
