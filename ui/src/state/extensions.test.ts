import { describe, expect, it, vi } from 'vitest';
vi.mock('./app.svelte', () => ({ app: {}, attempt: (p: unknown) => p, listen: () => {} }));
import { nameFor, request } from './extensions.svelte';

describe('extensions', () => {
  it('names a file after the idea', () => {
    expect(nameFor('Mark every page that shows an email address', [])).toBe('mark-page-shows');
    expect(nameFor('Été: ¡añade!', [])).toBe('ete-anade');
    expect(nameFor('', [])).toBe('my-extension');
    expect(nameFor('日本', ['my-extension', 'my-extension-2'])).toBe('my-extension-3');
    expect(nameFor('x'.repeat(80), ['x'.repeat(28)])).toMatch(/^x{28}-2$/);
  });
  it('tells the assistant where to read and write', () => {
    const text = request(' find keys ', '/d/ext');
    expect(text).toContain('does this: find keys\n');
    expect(text).toContain('/d/ext/GUIDE.md');
  });
});
