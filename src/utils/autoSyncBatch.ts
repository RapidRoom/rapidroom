import type { Adjustments } from './adjustments';
import { sameAdjustmentValue } from './editHistory';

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

/** Says that these adjustments are a photo's state after (or, `undone`, before) a Library batch edit. */
export interface BatchMark {
  id: number;
  undone: boolean;
}

const marks = new WeakMap<Adjustments, BatchMark[]>();

export const markBatchEdit = (adjustments: Adjustments, mark: BatchMark) =>
  marks.set(adjustments, [...(marks.get(adjustments) ?? []), mark]);

let loaded: { path: string; adjustments: Adjustments; batches: BatchMark[] } | undefined;

/** The Editor's form of the edits it loaded, and the batches that left the photo with them. */
export const setLoadedBatches = (next: typeof loaded) => {
  loaded = next;
};

/** Sent with a save, so that Library undo doesn't take the save for a later edit of the photo. */
export const batchesOf = (adjustments: Adjustments, path?: string): { batches?: BatchMark[] } => {
  const isLoaded = loaded && loaded.path === path && sameAdjustmentValue(loaded.adjustments, adjustments);
  const batches = [...(marks.get(adjustments) ?? []), ...(isLoaded ? loaded!.batches : [])];
  return batches.length ? { batches } : {};
};
