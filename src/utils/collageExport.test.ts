import { expect, it } from 'vitest';
import { MAX_EXPORT_DIMENSION, clampExportDimension, isValidExportSize } from './collageExport';

it('refuses sizes the canvas cannot produce', () => {
  expect(isValidExportSize(0, 3000)).toBe(false);
  expect(isValidExportSize(3000, 0)).toBe(false);
  expect(isValidExportSize(3000, MAX_EXPORT_DIMENSION + 1)).toBe(false);
  expect(isValidExportSize(3000, 2000)).toBe(true);
});

it('caps typed values at the limit and never goes negative', () => {
  expect(clampExportDimension(99999)).toBe(MAX_EXPORT_DIMENSION);
  expect(clampExportDimension(-5)).toBe(0);
  expect(clampExportDimension(1200)).toBe(1200);
});
