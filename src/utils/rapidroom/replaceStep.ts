import { debouncedSetHistory, useEditorStore } from '../../store/useEditorStore';
import type { Adjustments } from '../adjustments';
import { rememberStyleSnapshot, styleSnapshot } from '../appliedPreset';
import { batchesOf, markBatchEdit } from '../autoSyncBatch';
import { keepManualStyleEdits } from '../styleStack';
import { keepStrokesOfStep } from './objectStrokes';

/** For a History step that gets an AI result: its Styles, Library batches and waiting strokes belong to its object. */
export const replaceStep = (path: string | undefined, step: Adjustments, next: Adjustments) => {
  keepStrokesOfStep(step, next);
  if (!path) return next;
  const stack = styleSnapshot(path, step);
  if (stack !== undefined && styleSnapshot(path, next) === undefined)
    rememberStyleSnapshot(path, next, stack && keepManualStyleEdits(stack, next));
  batchesOf(step, path).batches?.forEach((mark) => markBatchEdit(next, mark));
  return next;
};

/** The current step gets the values that the Editor has now, instead of a new one after it. */
export const landInStep = (step: Adjustments) => {
  debouncedSetHistory.cancel();
  const { adjustments, history, historyIndex, selectedImage } = useEditorStore.getState();
  replaceStep(selectedImage?.path, step, adjustments);
  useEditorStore.setState(({ historyDetails, historyLabels, historySteps }) => ({
    history: [...history.slice(0, historyIndex), adjustments],
    historyDetails: historyDetails.slice(0, historyIndex + 1),
    historyLabels: historyLabels.slice(0, historyIndex + 1),
    historySteps: historySteps.slice(0, historyIndex + 1),
  }));
};

/** Runs an update that only completes this step. False, without the update, when it is not the current one. */
export const amendStep = (step: Adjustments, update: () => void) => {
  debouncedSetHistory.flush();
  const { history, historyIndex } = useEditorStore.getState();
  if (history[historyIndex] !== step) return false;
  update();
  landInStep(step);
  return true;
};
