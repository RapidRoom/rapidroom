import { describe, expect, it } from 'vitest';
import {
  ADJUSTMENT_SECTIONS,
  copyableAdjustments,
  INITIAL_ADJUSTMENTS,
  pastePatch,
  withNewGroupKeys,
  type Adjustments,
} from '../adjustments';
import { adjustmentValuesEqual, CLASSIC_SECTION_KEYS, sectionDiffersFromDefaults } from './sectionReset';

const edited = (changes: Record<string, unknown>) => ({ ...INITIAL_ADJUSTMENTS, ...changes }) as Adjustments;

describe('sectionDiffersFromDefaults', () => {
  it('is false for untouched values', () => {
    expect(sectionDiffersFromDefaults(edited({}), INITIAL_ADJUSTMENTS, ADJUSTMENT_SECTIONS.basic)).toBe(false);
  });

  it('is true only for the section that was edited', () => {
    const adjustments = edited({ exposure: 0.5 });
    expect(sectionDiffersFromDefaults(adjustments, INITIAL_ADJUSTMENTS, ADJUSTMENT_SECTIONS.basic)).toBe(true);
    expect(sectionDiffersFromDefaults(adjustments, INITIAL_ADJUSTMENTS, ADJUSTMENT_SECTIONS.effects)).toBe(false);
  });

  it('compares nested values structurally and treats null like unset', () => {
    expect(adjustmentValuesEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 2 }] })).toBe(true);
    expect(adjustmentValuesEqual({ a: [1, { b: 2 }] }, { a: [1, { b: 3 }] })).toBe(false);
    expect(adjustmentValuesEqual(null, undefined)).toBe(true);
    expect(adjustmentValuesEqual(0, null)).toBe(false);
  });

  it('knows where the Classic sections keep their values', () => {
    expect(sectionDiffersFromDefaults(edited({ clarity: 20 }), INITIAL_ADJUSTMENTS, CLASSIC_SECTION_KEYS.basic)).toBe(
      true,
    );
    expect(sectionDiffersFromDefaults(edited({ clarity: 20 }), INITIAL_ADJUSTMENTS, CLASSIC_SECTION_KEYS.detail)).toBe(
      false,
    );
  });

  it('resets, copies and pastes Strong Colors with Vibrance and Saturation', () => {
    const adjustments = edited({ strongColors: -40 });
    for (const keys of [ADJUSTMENT_SECTIONS.color, CLASSIC_SECTION_KEYS.basic]) {
      expect(sectionDiffersFromDefaults(adjustments, INITIAL_ADJUSTMENTS, keys)).toBe(true);
    }
    expect(pastePatch(copyableAdjustments(adjustments), null)).toEqual({ strongColors: -40 });
    // A choice of settings saved before the slider existed.
    expect(withNewGroupKeys(['vibrance'])).toContain('strongColors');
  });

  it('only names keys that exist in the default adjustments', () => {
    // The lens policy version is optional: only raws get one from their defaults.
    const known = new Set([...Object.keys(INITIAL_ADJUSTMENTS), 'cameraLensCorrectionVersion']);
    const missing = Object.entries(CLASSIC_SECTION_KEYS).flatMap(([id, keys]) =>
      keys.filter((key) => !known.has(key)).map((key) => `${id}.${key}`),
    );
    expect(missing).toEqual([]);
  });
});
