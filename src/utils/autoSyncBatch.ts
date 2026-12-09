import type { Adjustments } from './adjustments';

let batchResult: { path: string; adjustments: Adjustments } | undefined;

export function markBatchAdjustment(path: string, adjustments: Adjustments): void {
  batchResult = { path, adjustments };
}

export function consumeBatchAdjustment(path: string, adjustments: Adjustments): boolean {
  if (batchResult?.path !== path) return false;
  const matches = batchResult.adjustments === adjustments;
  if (matches) batchResult = undefined;
  return matches;
}
