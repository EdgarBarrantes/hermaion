// Lists taller than a browser can make an element are scrolled by row, not by pixel.
import { describe, expect, it } from 'vitest';
import { scrollMap, SCROLL_MAX } from '../src/lib/virtual';

describe('tall lists', () => {
  it('reaches the last row of a 32 MB hex dump', () => {
    const full = Math.ceil((32 << 20) / 16) * 18;
    const height = 600;
    const m = scrollMap(full, height);
    expect(m.size).toBeLessThanOrEqual(SCROLL_MAX);
    expect(SCROLL_MAX).toBeLessThan(33_554_432);
    expect(m.virtual(m.size - height)).toBe(full - height);
    expect(m.virtual(0)).toBe(0);
    expect(m.scroll(full - height)).toBe(m.size - height);
  });

  it('leaves short lists as they are', () => {
    const m = scrollMap(1000, 600);
    expect([m.size, m.scaled, m.virtual(123), m.scroll(123)]).toEqual([1000, false, 123, 123]);
  });
});
