import type { Adjustments } from '../adjustments';
import { ADJUSTMENT_SECTIONS, CURVE_ADJUSTMENT_KEYS, ColorAdjustment, DetailsAdjustment } from '../adjustments';

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null;

/** Structural equality for adjustment values; null and undefined count as the same "unset". */
export const adjustmentValuesEqual = (a: unknown, b: unknown): boolean => {
  if (Object.is(a, b) || (a == null && b == null)) return true;
  if (Array.isArray(a) || Array.isArray(b)) {
    return (
      Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => adjustmentValuesEqual(v, b[i]))
    );
  }
  if (isRecord(a) && isRecord(b)) {
    const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
    for (const key of keys) {
      if (!adjustmentValuesEqual(a[key], b[key])) return false;
    }
    return true;
  }
  return false;
};

/**
 * Keys a section resets but never shows. Sidecars written before these exposure- and
 * lens-policy markers hold older values than fresh defaults, so counting them would show the
 * arrow on every older edit whose visible sliders are untouched.
 */
export const SECTION_RESET_UNSHOWN_KEYS: readonly string[] = [
  'baselineExposure',
  'cameraExposureCompensation',
  'cameraLensCorrectionVersion',
];

/** True when any of the section's keys (less `ignore`) holds something other than its default. */
export const sectionDiffersFromDefaults = (
  adjustments: Adjustments,
  defaults: Adjustments,
  keys: readonly string[],
  ignore: readonly string[] = [],
): boolean => {
  if (adjustments === defaults) return false;
  const current = adjustments as unknown as Record<string, unknown>;
  const initial = defaults as unknown as Record<string, unknown>;
  return keys.some((key) => !ignore.includes(key) && !adjustmentValuesEqual(current[key], initial[key]));
};

/**
 * The adjustment keys behind each Classic (Lightroom-style) section, which mixes parts of
 * the standard sections. Keyed by the Classic section id.
 */
export const CLASSIC_SECTION_KEYS: Record<string, readonly string[]> = {
  basic: [
    ...ADJUSTMENT_SECTIONS.basic,
    ColorAdjustment.Temperature,
    ColorAdjustment.Tint,
    ColorAdjustment.WhiteBalance,
    ColorAdjustment.Saturation,
    ColorAdjustment.Vibrance,
    ColorAdjustment.StrongColors,
    ColorAdjustment.Hue,
    'monochromeEnabled',
    DetailsAdjustment.Structure,
    DetailsAdjustment.Clarity,
    DetailsAdjustment.Dehaze,
  ],
  curve: CURVE_ADJUSTMENT_KEYS,
  mixer: [ColorAdjustment.Hsl, 'pointColor', 'monochromeMix'],
  grading: [
    ColorAdjustment.ColorGrading,
    'monochromeFilm',
    'monochromeFilterHue',
    'monochromeFilterStrength',
    'monochromeToning',
  ],
  detail: [
    DetailsAdjustment.Sharpness,
    DetailsAdjustment.SharpnessThreshold,
    DetailsAdjustment.LumaNoiseReduction,
    DetailsAdjustment.ColorNoiseReduction,
  ],
  lens: [
    'lensMaker',
    'lensModel',
    'lensDistortionAmount',
    'lensVignetteAmount',
    'lensTcaAmount',
    'lensDistortionEnabled',
    'lensTcaEnabled',
    'lensVignetteEnabled',
    'lensNoZoomOut',
    'lensCorrectionMode',
    'cameraLensCorrectionVersion',
    DetailsAdjustment.AutoLateralCa,
    DetailsAdjustment.ChromaticAberrationRedCyan,
    DetailsAdjustment.ChromaticAberrationBlueYellow,
    DetailsAdjustment.DefringePurpleAmount,
    DetailsAdjustment.DefringePurpleHueLo,
    DetailsAdjustment.DefringePurpleHueHi,
    DetailsAdjustment.DefringeGreenAmount,
    DetailsAdjustment.DefringeGreenHueLo,
    DetailsAdjustment.DefringeGreenHueHi,
  ],
  transform: [
    'transformDistortion',
    'transformVertical',
    'transformHorizontal',
    'transformRotate',
    'transformAspect',
    'transformScale',
    'transformXOffset',
    'transformYOffset',
    'guidedPerspective',
  ],
  effects: ADJUSTMENT_SECTIONS.effects,
  calibration: ['colorCalibration'],
};
