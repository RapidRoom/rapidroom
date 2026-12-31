import type { Adjustments } from '../adjustments';
import { rememberStyleSnapshot, styleSnapshot } from '../appliedPreset';
import { batchesOf, markBatchEdit } from '../autoSyncBatch';
import { keepManualStyleEdits } from '../styleStack';

/** For a History step that gets an AI result: its applied Styles and Library batches belong to its object. */
export const replaceStep = (path: string | undefined, step: Adjustments, next: Adjustments) => {
  if (!path) return next;
  const stack = styleSnapshot(path, step);
  if (stack !== undefined && styleSnapshot(path, next) === undefined)
    rememberStyleSnapshot(path, next, stack && keepManualStyleEdits(stack, next));
  batchesOf(step, path).batches?.forEach((mark) => markBatchEdit(next, mark));
  return next;
};
