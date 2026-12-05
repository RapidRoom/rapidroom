import type { FilterCriteria } from '../types/library';

/** A photo's sharpness from the backend's focus scorer (issue #744). */
export interface FocusScore {
  /** 0-100, higher is sharper. Compares photos taken in similar conditions. */
  sharpness: number;
  /** 0 = not blurry; 1 = blurry at High culling sensitivity; 2 = at Medium; 3 = at Low. */
  blurLevel: number;
}

/** null: measured, nothing to score (a video, or a raw without a usable preview). */
export type FocusScores = Record<string, FocusScore | null>;

export type SharpnessFilter = NonNullable<FilterCriteria['sharpness']>;
export type SharpnessLevel = NonNullable<FilterCriteria['sharpnessLevel']>;

const BLUR_LEVEL_AT: Record<SharpnessLevel, number> = { low: 3, medium: 2, high: 1 };

/** Uses the culling modal's Low/Medium/High blur thresholds, so the two agree. */
export const matchesSharpnessFilter = (
  score: FocusScore | null | undefined,
  filter: SharpnessFilter = 'all',
  level: SharpnessLevel = 'medium',
): boolean => {
  if (filter === 'all') return true;
  if (!score) return false;
  const blurry = score.blurLevel >= BLUR_LEVEL_AT[level];
  return filter === 'blurry' ? blurry : !blurry;
};

/**
 * The filter criteria to save in settings. The Blurry / Sharp choice is left out: restored
 * after a restart it would hide every photo until the folder has been scored again.
 */
export const withoutSharpnessFilter = <T extends Partial<FilterCriteria>>(criteria: T): Omit<T, 'sharpness'> => {
  const { sharpness: _sharpness, ...rest } = criteria;
  return rest;
};

export const sharpnessFilterActive = (criteria: FilterCriteria): boolean =>
  !!criteria.sharpness && criteria.sharpness !== 'all';

/** Ascending order by sharpness; photos without a score go last in either direction. */
export const compareSharpness = (
  a: FocusScore | null | undefined,
  b: FocusScore | null | undefined,
  descending: boolean,
): number => {
  if (!a || !b) return a ? -1 : b ? 1 : 0;
  const comparison = a.sharpness - b.sharpness;
  return descending ? -comparison : comparison;
};
