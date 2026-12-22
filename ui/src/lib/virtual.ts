/** Tallest element made: browsers stop somewhere above 33 million pixels. */
export const SCROLL_MAX = 16_000_000;

/**
 * For a list `full` pixels tall in a view of `height`: how tall to make the scrolled element,
 * and how its scroll position maps to a position in the list.
 */
export function scrollMap(full: number, height: number) {
  const scaled = full > SCROLL_MAX;
  const size = scaled ? SCROLL_MAX : full;
  const ratio = scaled ? (full - height) / (size - height) : 1;
  return { scaled, size, virtual: (scroll: number) => scroll * ratio, scroll: (virtual: number) => virtual / ratio };
}
