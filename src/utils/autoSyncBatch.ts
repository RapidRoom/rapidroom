import type { Adjustments } from './adjustments';
import { sameAdjustmentValue } from './editHistory';

let batchResult: { path: string; adjustments: Adjustments } | undefined;
/** The same for values that were written into the open photo's file while it had unsaved edits (#1328). */
let writtenResult: { path: string; take: (adjustments: Adjustments) => Adjustments } | undefined;

export function markBatchAdjustment(path: string, adjustments: Adjustments): void {
  batchResult = { path, adjustments };
}

export const markWrittenAdjustment = (path: string, take: (adjustments: Adjustments) => Adjustments) => {
  const earlier = writtenResult?.path === path ? writtenResult.take : null;
  writtenResult = { path, take: earlier ? (adjustments) => take(earlier(adjustments)) : take };
};

/**
 * The adjustments that the other photos don't need: those a batch, an undo or a redo gave the photo, or what was
 * written meanwhile on top of `before`.
 */
export function consumeBatchAdjustment(path: string, before?: Adjustments): Adjustments | undefined {
  const adjustments = batchResult?.path === path ? batchResult.adjustments : before;
  const take = writtenResult?.path === path ? writtenResult.take : null;
  if (batchResult?.path === path) batchResult = undefined;
  if (take) writtenResult = undefined;
  return adjustments && take ? take(adjustments) : adjustments;
}

/** After another photo or recipe was loaded, unless that is the batch's result. */
export function dropBatchAdjustment(loaded: Adjustments): void {
  if (batchResult?.adjustments !== loaded) batchResult = undefined;
  writtenResult = undefined;
}

/** The open photo of each synced batch. A copy of that photo has the same steps in its saved History, but no part in them. */
const syncSources = new Map<number, { path: string; synced: { paths: string[] } }>();
export const setSyncSource = (id: number, path: string, synced: { paths: string[] }) =>
  syncSources.set(id, { path, synced });
export const isSyncSource = (id: number, path: string) => syncSources.get(id)?.path === path;
export const moveSyncSources = (follow: (path: string) => string) =>
  syncSources.forEach((source) => {
    source.path = follow(source.path);
    source.synced.paths = source.synced.paths.map(follow);
  });

/** Says that these adjustments are a photo's state after (or, `undone`, before) a Library batch edit. */
export interface BatchMark {
  id: number;
  undone: boolean;
}

const marks = new WeakMap<Adjustments, BatchMark[]>();

export const markBatchEdit = (adjustments: Adjustments, mark: BatchMark) =>
  marks.set(adjustments, [...(marks.get(adjustments) ?? []), mark]);

const incomplete = new WeakSet<Adjustments>();

/**
 * A background AI result was written into the photo's file while a Library undo ran: Undo or Redo can bring
 * back a file that has it, which these steps of the Editor don't.
 */
export const markIncomplete = (steps: Array<Adjustments | null>) =>
  steps.forEach((step) => step && incomplete.add(step));
export const isIncomplete = (step: Adjustments) => incomplete.has(step);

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
