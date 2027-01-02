import { invoke } from '@tauri-apps/api/core';
import { debouncedSetHistory, isResettingHistory, useEditorStore } from '../../store/useEditorStore';
import { Invokes } from '../../types/invokes';
import { includeWhiteBalanceOffsets } from '../adjustmentCapture';
import { COPYABLE_ADJUSTMENT_KEYS, INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { dropBatchAdjustment, isSyncSource, markBatchAdjustment, setSyncSource } from '../autoSyncBatch';
import { describeHistoryChange, withStepId } from '../editHistory';
import { prepareEditorDraftsForBatch } from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';
import { copyLensPolicyVersion } from '../lensPolicyVersion';
import { styleSnapshot } from '../appliedPreset';
import { withoutStyles, type StyleStack } from '../styleStack';
import { APPLIED_STYLES, sendStyles, styleStepsBetween, type StylesChange } from './pasteStyles';
import { timesForgotten } from '../libraryUndo';
import { isNewestWrite, queuePhotosWrite } from '../photoWriteQueue';
import { errorText } from '../errors';
import { changedEyes, withEyes } from './sectionEyes';
import { noneSaved, reportUnsaved, unsavedEdits } from './unsavedPhotos';
import {
  countBatchEdits,
  nextBatchId,
  sendBatchEdit,
  showSwapReport,
  swapBatches,
  type SwapReport,
} from './batchEdits';

// #925: with Auto Sync, an edit of the open photo also goes to the other selected photos. What one
// History step wrote to them is one batch in the backend, which keeps their earlier edits. Undo, redo
// and jumps in the History swap the batches of the steps they cross, whatever is selected by then.

interface SyncedStep {
  id: number;
  paths: string[];
  /** How many photos the batch visibly changed; known once its commands have ended. */
  count: number;
  forgotten: number;
}

/** By the id of the History step. An AI result that lands in a sent step adds a batch, so that a photo edited meanwhile keeps its edit. */
const syncedSteps = new Map<string, SyncedStep[]>();

/** The newest sync, while its edit is not a History step yet: that step will follow `base`. */
let open: { base: Adjustments | null; to: Adjustments; step?: SyncedStep } | null = null;

const changesBetween = (from: Adjustments, to: Adjustments, includedKeys: string[]): Partial<Adjustments> => {
  const changes: Partial<Adjustments> = {};
  for (const key of Object.keys(to) as Array<keyof Adjustments>) {
    if (includedKeys.includes(key as string) && JSON.stringify(to[key]) !== JSON.stringify(from[key]))
      changes[key] = to[key];
  }
  if (
    includedKeys.includes('lensCorrectionMode') &&
    to.cameraLensCorrectionVersion !== from.cameraLensCorrectionVersion
  ) {
    changes.lensCorrectionMode = to.lensCorrectionMode;
  }
  includeWhiteBalanceOffsets(to, changes, includedKeys);
  return changes;
};

/** An edit sends many changes; one message at a time. */
const UNSYNCED = 'auto-sync-unsaved';

/** The same Style steps as in the Editor, on each photo's own list. */
const sendStyleSteps = (step: SyncedStep, paths: string[], change: StylesChange) => {
  paths.forEach((path) => globalImageCache.delete(path));
  const count = async () => (step.count = await countBatchEdits(step.id));
  void sendStyles(paths, change, step, count).then(({ failed }) =>
    reportUnsaved(unsavedEdits(failed), paths, UNSYNCED),
  );
};

const send = (step: SyncedStep, paths: string[], adjustments: Partial<Adjustments>, dropsStyles: boolean) => {
  const forgetImages = () => paths.forEach((path) => globalImageCache.delete(path));
  forgetImages();
  sendBatchEdit(
    step,
    paths,
    async (batch) => {
      try {
        const result = await invoke<{ failed?: Array<{ path: string; error: string }> } | undefined>(
          Invokes.ApplyAdjustmentsToPaths,
          { adjustments, ...(dropsStyles ? { dropsStyles } : {}), ...batch },
        );
        reportUnsaved(unsavedEdits(result?.failed ?? []), paths, UNSYNCED);
      } finally {
        step.count = await countBatchEdits(step.id);
      }
    },
    true,
  )
    .catch((error) => reportUnsaved(noneSaved(paths, error), paths, UNSYNCED))
    .finally(forgetImages);
};

/** A pause during a drag makes a History step before the slider is let go: makes one step of all since `base`. */
const joinSteps = (before: Adjustments | null, to: Adjustments) => {
  debouncedSetHistory.flush();
  useEditorStore.setState((state) => {
    const { history, historyDetails, historyLabels, historySteps } = state;
    const base = history.indexOf(before);
    if (base < 0) return state;
    const details = withStepId(describeHistoryChange(before ?? INITIAL_ADJUSTMENTS, to, 'user'));
    return {
      history: [...history.slice(0, base + 1), to],
      historyDetails: [...historyDetails.slice(0, base + 1), details],
      historyLabels: [...historyLabels.slice(0, base + 1), details.label],
      historySteps: [...historySteps.slice(0, base + 1), historySteps.at(-1)!],
      historyIndex: base + 1,
    };
  });
};

/** Sends what the open photo's edit changed to the other selected photos, as one batch per History step. */
export const syncToSelection = (
  paths: string[],
  from: Adjustments,
  to: Adjustments,
  includedKeys = COPYABLE_ADJUSTMENT_KEYS,
) => {
  const { history, historyIndex, selectedImage } = useEditorStore.getState();
  const isSaved = history.includes(from);
  // Until `from` is a History step itself, the edit goes on with the step that `from` began.
  const continued = !isSaved && open?.to === from ? open : null;
  const base = history.indexOf(continued ? continued.base : from);
  const [before, after] = [from, to].map((adjustments) =>
    selectedImage ? styleSnapshot(selectedImage.path, adjustments) : undefined,
  );
  const styleSteps = before === undefined ? null : styleStepsBetween(before, after);
  const steps = includedKeys.includes(APPLIED_STYLES) ? styleSteps : null;
  const ownEdits = (adjustments: Adjustments, stack?: StyleStack | null) =>
    steps && stack ? withoutStyles(stack) : adjustments;
  const previous = ownEdits(from, before);
  const edited = ownEdits(to, after);
  const changes = changesBetween(previous, edited, includedKeys);
  const eyes = changedEyes(previous, edited, includedKeys);
  // The list of masks is sent whole, with those of the Styles.
  if (steps && changes.masks) changes.masks = to.masks;
  let step = continued?.step;
  if (steps || Object.keys(changes).length > 0 || Object.keys(eyes).length > 0) {
    step ??= { id: nextBatchId(), paths: [], count: 0, forgotten: timesForgotten() };
    step.paths = [...new Set([...step.paths, ...paths])];
    if (selectedImage) setSyncSource(step.id, selectedImage.path, step);
    const patch = withEyes(copyLensPolicyVersion(to, changes), edited);
    if (Object.keys(eyes).length > 0) patch.activeTools = { ...patch.activeTools, ...eyes };
    if (steps) sendStyleSteps(step, paths, { steps, patch });
    else send(step, paths, patch, styleSteps !== null);
    if (base >= 0 && historyIndex - base > (history[historyIndex] === to ? 1 : 0)) joinSteps(history[base], to);
  }
  const now = useEditorStore.getState();
  if (now.history[now.historyIndex] === to) {
    open = null;
    if (step) keepStep(now.historyDetails[now.historyIndex]?.id, step);
  } else open = { base: now.history[now.historyIndex], to, step };
};

const keepStep = (id: string | undefined, step: SyncedStep) => {
  if (!id) return;
  const steps = syncedSteps.get(id) ?? [];
  if (!steps.includes(step)) syncedSteps.set(id, [...steps, step]);
};

/** A swap starts this long after the last key press that joined it. A held-down key gives a step about every 55 ms. */
const PRESS_PAUSE_MS = 100;
/** The pause counts from when the press was drawn: with many photos that alone can take as long. */
const notePress = (swap: { pressedAt: number }) => {
  swap.pressedAt = performance.now();
  setTimeout(() => (swap.pressedAt = performance.now()));
};

/** The swap that waits for its turn. Further key presses join it, so that each photo is written once. */
let waiting: {
  steps: SyncedStep[];
  paths: Set<string>;
  undo: boolean;
  pressedAt: number;
  turn?: Promise<void>;
} | null = null;
let unfinished = 0;
const reports: Array<SwapReport | null> = [];

const swapSteps = async (steps: SyncedStep[], undo: boolean) => {
  const paths = [...new Set(steps.flatMap((step) => step.paths))];
  if (
    waiting?.turn &&
    waiting.undo === undo &&
    paths.every((path) => waiting!.paths.has(path)) &&
    isNewestWrite([...waiting.paths], waiting.turn)
  ) {
    waiting.steps.push(...steps);
    notePress(waiting);
    return;
  }
  const forgetImages = () => paths.forEach((path) => globalImageCache.delete(path));
  forgetImages();
  prepareEditorDraftsForBatch(paths);
  const swap: NonNullable<typeof waiting> = {
    steps: [...steps],
    paths: new Set(paths),
    undo,
    pressedAt: 0,
  };
  notePress(swap);
  waiting = swap;
  unfinished += 1;
  try {
    swap.turn = queuePhotosWrite(paths, async () => {
      for (let left; (left = swap.pressedAt + PRESS_PAUSE_MS - performance.now()) > 0;)
        await new Promise((resolve) => setTimeout(resolve, left));
      if (waiting === swap) waiting = null;
      // After a rename, another photo can have the path.
      const known = swap.steps.filter((step) => step.forgotten === timesForgotten());
      if (known.length < swap.steps.length) reports.push(null);
      const ids = known.filter((step) => step.count).map((step) => step.id);
      if (ids.length > 0) reports.push(await swapBatches(ids, undo));
    });
    await swap.turn;
  } catch (err) {
    reports.push({ restored: [], skipped: 0, failed: paths.map((path) => ({ path, error: errorText(err) })) });
  }
  forgetImages();
  unfinished -= 1;
  // One message for a held-down Ctrl+Z.
  if (!unfinished) showSwapReport(reports.splice(0));
};

useEditorStore.subscribe((state, previous) => {
  const path = state.selectedImage?.path;
  const isOtherPhoto = path !== previous.selectedImage?.path;
  // An XMP import or a Style batch replaced the open photo's recipe: not an edit for the other photos.
  if (path && !isOtherPhoto && isResettingHistory() && state.selectedImage?.isReady)
    markBatchAdjustment(path, state.adjustments);
  else if (isOtherPhoto || isResettingHistory()) dropBatchAdjustment(state.adjustments);
  if (state.history !== previous.history) {
    const isNewStep =
      open &&
      previous.history[previous.historyIndex] === open.base &&
      state.history[state.historyIndex - 1] === open.base;
    if (isNewStep && open?.step) keepStep(state.historyDetails[state.historyIndex]?.id, open.step);
    if (isNewStep && open?.to === state.history[state.historyIndex]) open = null;
    return;
  }
  if (!path || state.historyIndex === previous.historyIndex) return;
  open = null;
  // The next sync starts from here: the other photos have their own values for this step.
  markBatchAdjustment(path, state.adjustments);
  const undo = state.historyIndex < previous.historyIndex;
  const [low, high] = [state.historyIndex, previous.historyIndex].sort((a, b) => a - b);
  const crossed = state.historyDetails
    .slice(low + 1, high + 1)
    .flatMap((details) => syncedSteps.get(details?.id ?? '') ?? [])
    .filter((step) => step.forgotten !== timesForgotten() || isSyncSource(step.id, path));
  if (crossed.length > 0) void swapSteps(undo ? crossed.reverse() : crossed, undo);
});
