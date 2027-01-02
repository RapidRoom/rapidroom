import { expect, it } from 'vitest';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, type Adjustments } from '../adjustments';
import { holds, takeWritten } from './writtenMeanwhile';

const state = (edits: Partial<Adjustments>): Adjustments => ({ ...structuredClone(INITIAL_ADJUSTMENTS), ...edits });
const crop = (x: number) => ({ unit: 'px' as const, x, y: 0, width: 50, height: 50 });

it('gives the values that were written, except those the user changed', () => {
  const take = takeWritten(state({ exposure: 1 }), state({ exposure: 2, contrast: 5, blacks: 3 }));
  expect(take(state({ exposure: 1, contrast: 7 }))).toEqual(state({ exposure: 2, contrast: 7, blacks: 3 }));
  const saved = state({ exposure: 1 });
  expect(take(saved)).toBe(take(saved));
});

it('leaves a state alone that has nothing to take, and does not bring back a value the Editor itself has saved', () => {
  const before = state({ exposure: 1 });
  expect(takeWritten(before, state({ exposure: 1 }))(before)).toBe(before);
  const had = (key: string, value: unknown) => key === 'exposure' && value === 2;
  expect(takeWritten(before, state({ exposure: 2 }), had)(before)).toBe(before);
});

it('keeps the crop with its rotation, and a lens with its numbers', () => {
  const frame = takeWritten(state({}), state({ rotation: 3, crop: crop(3), contrast: 5 }));
  expect(frame(state({ crop: crop(9) }))).toEqual(state({ crop: crop(9), contrast: 5 }));
  expect(frame(state({ exposure: 1 }))).toEqual(state({ exposure: 1, rotation: 3, crop: crop(3), contrast: 5 }));
  const lens = takeWritten(state({}), state({ lensModel: 'A', lensDistortionAmount: 40 }));
  expect(lens(state({ lensModel: 'B' }))).toEqual(state({ lensModel: 'B' }));
});

it('does not give a mask to the steps before it when the file has it with all its values', () => {
  const masks = [{ id: 'm', name: 'Mask', visible: true, invert: false, opacity: 100, adjustments: {}, subMasks: [] }];
  const withMask = state({ masks: masks as unknown as Adjustments['masks'] });
  const file = normalizeLoadedAdjustments({ ...withMask, exposure: 2 });
  expect(takeWritten(state({}), file, holds([withMask]))(state({}))).toEqual(state({ exposure: 2 }));
});
