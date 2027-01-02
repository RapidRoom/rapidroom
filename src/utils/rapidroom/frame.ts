import originalAdjustmentKeys from '../originalAdjustmentKeys.json';
import { CROP_GEOMETRY_KEYS, type Adjustments } from '../adjustments';
import { sameAdjustmentValue } from '../editHistory';

/** What decides where each part of the photo lies in the picture: crop, rotation, transform and lens geometry. */
export const FRAME_KEYS = [
  ...new Set([
    ...CROP_GEOMETRY_KEYS,
    ...originalAdjustmentKeys.crop,
    'lensCorrectionMode',
    'cameraLensCorrectionVersion',
    'lensMaker',
    'lensModel',
    'lensDistortionAmount',
    'lensDistortionEnabled',
    'lensNoZoomOut',
  ]),
] as Array<keyof Adjustments>;

const frameOf = (adjustments: Adjustments): Partial<Adjustments> =>
  Object.fromEntries(FRAME_KEYS.map((key) => [key, adjustments[key]]));

export const withFrameOf = (next: Adjustments, frame: Adjustments): Adjustments => ({ ...next, ...frameOf(frame) });

/** The crop tool's chosen ratio moves nothing by itself. */
export const hasSameFrame = (a: Adjustments, b: Adjustments) =>
  FRAME_KEYS.every((key) => key === 'aspectRatio' || sameAdjustmentValue(a[key] ?? null, b[key] ?? null));

export const frameKey = (adjustments: Adjustments) => JSON.stringify(frameOf(adjustments));
