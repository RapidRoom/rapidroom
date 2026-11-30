import originalAdjustmentKeys from './originalAdjustmentKeys.json';
import { Adjustments, INITIAL_ADJUSTMENTS } from './adjustments';

/** The neutral recipe used by the Editor's Original control, with display geometry retained. */
export const originalComparisonAdjustments = (adjustments: Adjustments): Adjustments => {
  const original: Adjustments = { ...INITIAL_ADJUSTMENTS };
  const preservedKeys = [...originalAdjustmentKeys.preserved, ...originalAdjustmentKeys.crop] as Array<
    keyof Adjustments
  >;
  preservedKeys.forEach((key) => {
    original[key] = adjustments[key];
  });
  return original;
};
