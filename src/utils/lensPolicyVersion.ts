import type { Adjustments } from './adjustments';

type LensPolicyVersion = NonNullable<Adjustments['cameraLensCorrectionVersion']>;

// What Auto lens correction means for an edit: 1 (2.6) uses Lensfun and the camera's own table,
// 2 (2.7) also the corrections stored inside a DNG, 3 (2.10) also finds a lens whose name has its
// words in another order. Edits keep the meaning they were made with.
export const LENS_POLICY_VERSION = 3 satisfies LensPolicyVersion;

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
  // A photo from 2.7 or later never goes back to an older policy with an older preset or copied edit.
  const kept = lensPolicyVersion(target);
  const own = lensPolicyVersion(source);
  const version = replacing && (kept < 2 || own > kept) ? own : kept;
  if (version > 0) result.cameraLensCorrectionVersion = version;
  else if (owns(target, 'cameraLensCorrectionVersion')) result.cameraLensCorrectionVersion = 0;
  else delete result.cameraLensCorrectionVersion;
  return result;
}
