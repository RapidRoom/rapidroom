import { Mask, type MaskParameters, type RangeSample } from '../../types/masks';

// Range masks, version 2; the maths is in src-tauri/src/masks/rapidroom_range.rs.
// Masks without `rangeVersion` keep the old sliders and the old maths.
const RANGE_VERSION = 2;
const MAX_RANGE_SAMPLES = 5;
const DEFAULT_REFINE = 50;

/** Around a picked tone: this much is fully selected, with this much fade beyond. */
const PICKED_HALF_WIDTH = 10;
const PICKED_FADE = 15;

export interface BrightnessRange {
  minLuminance: number;
  maxLuminance: number;
  minFade: number;
  maxFade: number;
}

export const FULL_BRIGHTNESS: BrightnessRange = { minLuminance: 0, maxLuminance: 100, minFade: 0, maxFade: 0 };

export const isRangeMask = (type: Mask | undefined) => type === Mask.Color || type === Mask.Luminance;

export const isNewRangeMask = (subMask: { type: Mask; parameters?: MaskParameters } | null | undefined) =>
  !!subMask && isRangeMask(subMask.type) && (subMask.parameters?.rangeVersion ?? 0) >= RANGE_VERSION;

/**
 * Whether dragging on the photo with Shift straightens it. Brushes and range masks use Shift
 * themselves: with a range mask a slip during Shift+click must not rotate the photo.
 */
export const shiftDragStraightens = ({
  isBrushActive,
  isCropping,
  isMasking,
  subMask,
}: {
  isBrushActive: boolean;
  isCropping: boolean;
  isMasking: boolean;
  subMask: Parameters<typeof isNewRangeMask>[0];
}) => !isBrushActive && !isCropping && !(isMasking && isNewRangeMask(subMask));

const decode = (level: number) => {
  const c = level / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};

/** CIE lightness, 0 to 100, of an 8-bit sRGB colour. */
export const lightnessOf = ([r, g, b]: readonly number[]) => {
  const y = 0.2126 * decode(r) + 0.7152 * decode(g) + 0.0722 * decode(b);
  return y > 216 / 24389 ? 116 * Math.cbrt(y) - 16 : (y * 24389) / 27;
};

const greyLevel = (lightness: number) => {
  const l = Math.min(1, Math.max(0, lightness / 100));
  const y = l > 0.08 ? ((l + 0.16) / 1.16) ** 3 : (l * 2700) / 24389;
  return 255 * (y <= 0.0031308 ? 12.92 * y : 1.055 * y ** (1 / 2.4) - 0.055);
};

const round = (value: number) => Math.round(value * 100) / 100;

// What 2.9 and older versions read: about the same range in the old maths. Same rules as
// `add_fallback` in rapidroom_range.rs, which checks them against the panel's fixture.
const withFallback = (type: Mask, parameters: MaskParameters): MaskParameters => {
  const next = { ...parameters };
  if (type === Mask.Luminance) {
    if (next.isInitialDraw) return next;
    const { minLuminance, maxLuminance, minFade, maxFade } = { ...FULL_BRIGHTNESS, ...next };
    const low = greyLevel(minLuminance - minFade);
    const high = greyLevel(maxLuminance + maxFade);
    const grey = round((low + high) / 2);
    next.reference = [grey, grey, grey];
    next.tolerance = round(Math.min(100, Math.max(1, (high - low) / 5.1)));
    return next;
  }
  const first = next.samples?.[0];
  if (first) {
    next.targetX = first.x;
    next.targetY = first.y;
  }
  if (first?.reference) next.reference = first.reference;
  else delete next.reference;
  next.tolerance = round(5 + 0.35 * (next.refine ?? DEFAULT_REFINE));
  return next;
};

/** A range mask as the panel adds it: nothing is selected until a click or a slider sets it. */
export const newRangeParameters = (type: Mask): MaskParameters =>
  withFallback(type, {
    rangeVersion: RANGE_VERSION,
    isInitialDraw: true,
    targetX: -10000,
    targetY: -10000,
    tolerance: 20,
    feather: 35,
    ...(type === Mask.Luminance ? FULL_BRIGHTNESS : { refine: DEFAULT_REFINE }),
  });

export const changeRange = (type: Mask, parameters: MaskParameters, changes: Partial<MaskParameters>) => {
  const next = { ...parameters, ...changes };
  // The brightness bar works without a click; a colour needs a sample first.
  if (type === Mask.Luminance || next.samples?.length) delete next.isInitialDraw;
  return withFallback(type, next);
};

export const removeRangeSample = (parameters: MaskParameters, index: number): MaskParameters => {
  const samples = (parameters.samples ?? []).filter((_, i) => i !== index);
  if (samples.length > 0) return changeRange(Mask.Color, parameters, { samples });
  const rest = { ...parameters, isInitialDraw: true, targetX: -10000, targetY: -10000 };
  delete rest.samples;
  return withFallback(Mask.Color, rest);
};

/** A click on the photo; `add` (Shift) keeps what is selected already. */
export const pickRange = (
  type: Mask,
  parameters: MaskParameters,
  sample: RangeSample,
  add: boolean,
): MaskParameters | null => {
  const picked = !parameters.isInitialDraw;
  if (type === Mask.Color) {
    const kept = add ? (parameters.samples ?? []) : [];
    if (kept.length >= MAX_RANGE_SAMPLES) return null;
    return changeRange(type, parameters, { samples: [...kept, sample] });
  }
  if (!sample.reference) return null;
  const tone = Math.round(lightnessOf(sample.reference));
  let minLuminance = Math.max(0, tone - PICKED_HALF_WIDTH);
  let maxLuminance = Math.min(100, tone + PICKED_HALF_WIDTH);
  let [minFade, maxFade] = [PICKED_FADE, PICKED_FADE];
  if (add && picked) {
    const current = { ...FULL_BRIGHTNESS, ...parameters };
    minLuminance = Math.min(current.minLuminance, minLuminance);
    maxLuminance = Math.max(current.maxLuminance, maxLuminance);
    ({ minFade, maxFade } = current);
  }
  return changeRange(type, parameters, {
    minLuminance,
    maxLuminance,
    minFade: Math.min(minFade, minLuminance),
    maxFade: Math.min(maxFade, 100 - maxLuminance),
    targetX: sample.x,
    targetY: sample.y,
  });
};

/** Where the canvas marks what was picked. */
export const rangeMarkers = (type: Mask, parameters: MaskParameters): Array<{ x: number; y: number }> => {
  if (type === Mask.Color && parameters.samples?.length) return parameters.samples;
  const { targetX: x, targetY: y } = parameters;
  return x !== undefined && y !== undefined && x >= 0 && y >= 0 ? [{ x, y }] : [];
};
