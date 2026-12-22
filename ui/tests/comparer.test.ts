// The Comparer's label: nothing is said about texts that have not been compared.
import { describe, expect, it } from 'vitest';
import { diffLabel, diffLines } from '../src/lib/diff';

describe('comparer label', () => {
  const texts = { a: 'one', b: 'two', by: 'lines' as const };
  const done = { ...texts, ops: diffLines('one', 'two'), note: '' };

  it('is never "Identical" while a comparison is out', () => {
    expect(diffLabel(texts, null)).toBe('Comparing');
    expect(diffLabel(texts, { a: '', b: '', by: 'lines', ops: [], note: '' })).toBe('Comparing');
    expect(diffLabel({ ...texts, b: 'changed' }, done)).toBe('Comparing');
    expect(diffLabel({ ...texts, by: 'words' }, done)).toBe('Comparing');
  });

  it('reports the finished comparison', () => {
    expect(diffLabel(texts, done)).toBe('2 differences');
    expect(diffLabel({ ...texts, b: 'one' }, { ...done, b: 'one', ops: diffLines('one', 'one') })).toBe('Identical');
    expect(diffLabel(texts, { ...done, ops: [], note: 'Too large' })).toBe('');
    expect(diffLabel({ a: '', b: '', by: 'lines' }, null)).toBe('');
  });
});
