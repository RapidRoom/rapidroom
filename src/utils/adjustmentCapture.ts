import { ADJUSTMENT_GROUPS, CAMERA_LOOK_KEYS, CURVE_ADJUSTMENT_KEYS, type Adjustments } from './adjustments';
import { withEyes } from './rapidroom/sectionEyes';
import { copyLensPolicyVersion, lensPolicyVersion } from './lensPolicyVersion';

const owns = (value: Partial<Adjustments>, key: string) => Object.prototype.hasOwnProperty.call(value, key);
const exposurePolicies = ['baselineExposure', 'cameraExposureCompensation'];
export const lensKeys = ADJUSTMENT_GROUPS.geometry.find((group) => group.keys.includes('lensCorrectionMode'))!.keys;

export function captureAdjustments(
  source: Partial<Adjustments>,
  keys: string[],
  defaults?: Adjustments,
): Partial<Adjustments> {
  const patch: Partial<Adjustments> = {};
  for (const key of keys) {
    if (owns(source, key) && (!defaults || JSON.stringify(source[key]) !== JSON.stringify(defaults[key]))) {
      patch[key] = structuredClone(source[key]);
    }
  }

  // One setting spread over several keys: a camera profile left on the target would hide a pasted Match Camera.
  for (const group of [CURVE_ADJUSTMENT_KEYS, CAMERA_LOOK_KEYS]) {
    if (!defaults || !group.some((key) => owns(patch, key))) continue;
    for (const key of group) {
      if (keys.includes(key) && owns(source, key)) patch[key] = structuredClone(source[key]);
    }
  }

  if (defaults) includeWhiteBalanceOffsets(source, patch, keys);

  // An intentional component/policy edit needs its interpretation, even when
  // its mode or numeric Exposure happens to equal the source photo's default.
  if (defaults && keys.includes('lensCorrectionMode')) {
    // An edit from 2.6 differs from today's defaults by version alone; that is not a choice of lens policy.
    const versionChanged = lensPolicyVersion(source) > 0 !== lensPolicyVersion(defaults) > 0;
    if (lensKeys.some((key) => owns(patch, key)) || (source.lensCorrectionMode === 'auto' && versionChanged)) {
      patch.lensCorrectionMode = source.lensCorrectionMode;
    }
  }
  if (
    defaults &&
    keys.includes('exposure') &&
    exposurePolicies.some((key) => owns(source, key) && source[key] !== defaults[key])
  ) {
    patch.exposure = source.exposure;
  }
  if (owns(patch, 'exposure')) {
    for (const key of exposurePolicies) {
      if (owns(source, key)) patch[key] = source[key];
    }
  }
  return withEyes(copyLensPolicyVersion(source, patch), source);
}

// The sliders are offsets from the absolute target. A patch that replaces
// that target must also carry the selected offsets, including zeros.
export function includeWhiteBalanceOffsets(
  source: Partial<Adjustments>,
  patch: Partial<Adjustments>,
  keys: string[],
): void {
  if (!owns(patch, 'whiteBalance')) return;
  for (const key of ['temperature', 'tint'] as const) {
    if (keys.includes(key) && owns(source, key)) patch[key] = source[key];
  }
}
