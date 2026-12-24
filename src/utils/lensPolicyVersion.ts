import type { Adjustments } from './adjustments';

type LensPolicyVersion = NonNullable<Adjustments['cameraLensCorrectionVersion']>;

// What Auto lens correction means for an edit: 1 (2.6) uses Lensfun and the camera's own table,
// 2 (2.7) also the corrections stored inside a DNG. Edits keep the meaning they were made with.
export const LENS_POLICY_VERSION = 2 satisfies LensPolicyVersion;

export const lensPolicyVersion = (recipe: Partial<Adjustments>): LensPolicyVersion =>
  recipe.cameraLensCorrectionVersion ?? 0;

const owns = (recipe: Partial<Adjustments>, key: string) => Object.prototype.hasOwnProperty.call(recipe, key);

// The version travels with an explicit lens policy, never as an interpolated slider.
export function copyLensPolicyVersion(source: Partial<Adjustments>, patch: Partial<Adjustments>) {
  const result = { ...patch };
  delete result.cameraLensCorrectionVersion;
  if (owns(patch, 'lensCorrectionMode') && lensPolicyVersion(source) > 0)
    result.cameraLensCorrectionVersion = lensPolicyVersion(source);
  return result;
}

export function normalizeLensPolicyVersion(
  merged: Partial<Adjustments>,
  source: Partial<Adjustments>,
  target: Partial<Adjustments>,
  amount = 100,
): Partial<Adjustments> {
  const result = { ...merged };
  const replacing = owns(source, 'lensCorrectionMode') && amount >= 100;
  // A photo already on the current policy never loses it to an older preset or copied edit.
  const kept = lensPolicyVersion(target);
  const version = replacing && kept < LENS_POLICY_VERSION ? lensPolicyVersion(source) : kept;
  if (version > 0) result.cameraLensCorrectionVersion = version;
  else if (owns(target, 'cameraLensCorrectionVersion')) result.cameraLensCorrectionVersion = 0;
  else delete result.cameraLensCorrectionVersion;
  return result;
}
