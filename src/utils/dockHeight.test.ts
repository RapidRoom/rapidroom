import { expect, it } from 'vitest';
import { clampDockHeight } from './dockHeight';

// #959: Rust keeps the height as a whole number, and 85% of an odd window is not one.
it('gives whole pixels', () => {
  expect(clampDockHeight(5000, 901, 2000)).toBe(766);
  expect(clampDockHeight(300.4, 901)).toBe(300);
});
