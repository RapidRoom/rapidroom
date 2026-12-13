import { describe, expect, it } from 'vitest';
import { adjacentInReadingOrder } from './sliderFieldOrder';

const at = (item: string, top: number) => ({ item, top });

describe('adjacentInReadingOrder', () => {
  it('goes to the next and the previous slider, top to bottom', () => {
    const rows = [at('a', 0), at('b', 30), at('c', 60)];
    expect(adjacentInReadingOrder(rows, 'a', 1)).toBe('b');
    expect(adjacentInReadingOrder(rows, 'b', 1)).toBe('c');
    expect(adjacentInReadingOrder(rows, 'c', -1)).toBe('b');
  });

  it('stops at either end so Tab can leave the panel', () => {
    const rows = [at('a', 0), at('b', 30)];
    expect(adjacentInReadingOrder(rows, 'a', -1)).toBeNull();
    expect(adjacentInReadingOrder(rows, 'b', 1)).toBeNull();
  });

  it('follows the drawn order when the DOM order differs', () => {
    const rows = [at('dom-first', 90), at('dom-second', 10), at('dom-third', 50)];
    expect(adjacentInReadingOrder(rows, 'dom-second', 1)).toBe('dom-third');
    expect(adjacentInReadingOrder(rows, 'dom-third', 1)).toBe('dom-first');
  });

  it('keeps DOM order for rows at the same height', () => {
    const rows = [at('a', 0), at('b', 0), at('c', 0)];
    expect(adjacentInReadingOrder(rows, 'a', 1)).toBe('b');
    expect(adjacentInReadingOrder(rows, 'b', -1)).toBe('a');
  });

  it('returns null for an item that is not in the list', () => {
    expect(adjacentInReadingOrder([at('a', 0)], 'x', 1)).toBeNull();
  });
});
