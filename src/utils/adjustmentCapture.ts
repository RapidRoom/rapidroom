import { ADJUSTMENT_GROUPS, CURVE_ADJUSTMENT_KEYS, type Adjustments } from './adjustments';
import { copyLensPolicyVersion, lensPolicyVersion } from './lensPolicyVersion';

const owns = (value: Partial<Adjustments>, key: string) => Object.prototype.hasOwnProperty.call(value, key);
const exposurePolicies = ['baselineExposure', 'cameraExposureCompensation'];
// Older edits lack this marker. That alone is no choice of exposure, but it travels with one.
const exposureMarkers = [...exposurePolicies, 'compactCameraExposure'];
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

  if (defaults && CURVE_ADJUSTMENT_KEYS.some((key) => owns(patch, key))) {
    for (const key of CURVE_ADJUSTMENT_KEYS) {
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
    for (const key of exposureMarkers) {
      if (owns(source, key)) patch[key] = source[key];
    }
  } else if (defaults) {
    delete patch.compactCameraExposure;
  }
  return copyLensPolicyVersion(source, patch);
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
