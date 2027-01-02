import { Channel, invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { noteShown, waitForImageReady } from '../../hooks/useEditorActions';
import { debouncedSetHistory, isAwaitingRecipe, useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { photoEditorImage } from '../../store/videoIntegration';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import type { Adjustments } from '../adjustments';
import { loadAppliedPreset, waitForAppliedPresetWrites } from '../appliedPreset';
import {
  batchesOf,
  isIncomplete,
  markBatchAdjustment,
  markBatchEdit,
  markWrittenAdjustment,
  type BatchMark,
} from '../autoSyncBatch';
import { adjustmentsFromMetadata } from '../developDefaults';
import {
  flushEditorDraftForImage,
  isEditorDraftSaved,
  isHeldForImport,
  markEditorDraftLoaded,
  markEditorDraftPersisted,
  prepareEditorDraftsForBatch,
  waitForPendingEditorSaves,
} from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';
import {
  forgetLibraryChange,
  nextLibraryUndo,
  NOTHING_STEPPED,
  recordLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
  type LibraryChange,
} from '../libraryUndo';
import { outdateReads, queuePhotosWrite, readAfterPhotoWrites } from '../photoWriteQueue';
import { loadSavedHistory } from '../savedHistory';
import { errorText } from '../errors';
import { reportUnsaved, unsavedEdits } from './unsavedPhotos';
import { replaceStep } from './replaceStep';
import { holdResults } from './resultsWait';
import {
  followResets,
  holds,
  knownFileState,
  noteWritten,
  takeWritten,
  timeNow,
  valuesOnTheWay,
  type Take,
} from './writtenMeanwhile';

// #888: one Library undo step for a command that edits many photos. The earlier edits stay in the
// backend (rapidroom_batch_undo.rs); the step only holds the batch's id. For the photo that is open
// in the Editor, the step takes the Editor's own step of the same batch along.

const LABELS = {
  paste: (count: number) => i18n.t('library.batchEdits.paste', { count }),
  reset: (count: number) => i18n.t('library.batchEdits.reset', { count }),
  lens: (count: number) => i18n.t('library.batchEdits.lens', { count }),
  straighten: (count: number) => i18n.t('library.batchEdits.straighten', { count }),
  auto: (count: number) => i18n.t('library.batchEdits.auto', { count }),
  edit: (count: number) => i18n.t('library.batchEdits.edit', { count }),
  style: (count: number) => i18n.t('library.batchEdits.style', { count }),
  lightroom: (count: number) => i18n.t('library.batchEdits.lightroom', { count }),
  dust: (_count: number) => i18n.t('editor.spots.healSelected'),
};

export interface BatchEdit {
  id: number;
  at: number;
  change: LibraryChange;
  finish(work: Promise<unknown>): Promise<void>;
}

export interface SwapReport {
  restored: string[];
  /** How many more photos only got their stars, flag, label or keywords back. */
  valuesOnly?: number;
  skipped: number;
  failed: { path: string; error: string }[];
}

let lastId = 0;
export const nextBatchId = () => (lastId = Math.max(Date.now(), lastId + 1));

const isBatchState = (id: number, undone: boolean, adjustments?: Adjustments | null) =>
  !!adjustments && !!batchesOf(adjustments).batches?.some((mark) => mark.id === id && mark.undone === undone);

/** Moves the Editor to its state before or after the batch, or reads the photo again. */
const followOpenPhoto = async ({ path }: SelectedImage, id: number, undo: boolean) => {
  const { history, historyIndex, goToHistoryIndex, adjustments: seen } = useEditorStore.getState();
  const target = historyIndex + (undo ? -1 : 1);
  const next = history[target];
  const isKnown = next && !isIncomplete(next) && isBatchState(id, undo, next);
  if (isKnown && isBatchState(id, !undo, history[historyIndex])) {
    markBatchAdjustment(path, next);
    markEditorDraftPersisted(path, next);
    goToHistoryIndex(target);
    // The Library's step brings the Editor's one back; it must not be offered on its own.
    if (undo)
      useEditorStore.setState(({ historySteps }) => ({
        historySteps: historySteps.map((step, index) => (index === historyIndex ? { ...step, undoneAt: 0 } : step)),
      }));
    return;
  }
  await readOpenPhotoAgain(path, seen);
};

const readFile = (path: string) => invoke<{ adjustments: unknown }>(Invokes.LoadMetadata, { path });

/** False when it is not shown: the user changed the photo or left it during the read. */
const readOpenPhotoAgain = async (path: string, seen: Adjustments, read = readFile) => {
  const { adjustments } = await read(path);
  const editor = useEditorStore.getState();
  // Left meanwhile: it went into the cache as it was before.
  if (editor.selectedImage?.path !== path) globalImageCache.delete(path);
  if (editor.selectedImage?.path !== path || editor.adjustments !== seen) return false;
  const fresh = adjustmentsFromMetadata(adjustments);
  const known = new Map(editor.historyDetails.map((details, index) => [details?.id, editor.historySteps[index]]));
  markBatchAdjustment(path, fresh);
  markEditorDraftPersisted(path, fresh);
  editor.resetHistory(fresh);
  await loadSavedHistory(path);
  // The file does not keep when a step was made and undone, and the redo order needs that.
  useEditorStore.setState(({ historyDetails, historySteps }) => ({
    historySteps: historySteps.map((step, index) => {
      const id = historyDetails[index]?.id;
      return (id && known.get(id)) || step;
    }),
  }));
  void loadAppliedPreset(path);
  return true;
};

const followSwap = async (restored: string[], id: number, undo: boolean, seen: Adjustments) => {
  restored.forEach((path) => globalImageCache.delete(path));
  const image = photoEditorImage();
  if (image && restored.includes(image.path)) {
    if (!image.isReady) {
      void holdResults(
        [image.path],
        waitForImageReady(image.path).then((isReady) => (isReady ? followOpenPhoto(image, id, undo) : undefined)),
      ).catch(console.error);
    } else if (useEditorStore.getState().adjustments === seen) {
      await followOpenPhoto(image, id, undo);
    }
  }
  const { libraryActivePath: path } = useLibraryStore.getState();
  if (!path || !restored.includes(path)) return;
  const { adjustments } = await invoke<{ adjustments: unknown }>(Invokes.LoadMetadata, { path });
  if (useLibraryStore.getState().libraryActivePath === path)
    useLibraryStore.getState().setLibrary({ libraryActiveAdjustments: adjustmentsFromMetadata(adjustments) });
};

export const settleEditor = async () => {
  flushEditorDraftForImage(photoEditorImage());
  await waitForAppliedPresetWrites();
  await waitForPendingEditorSaves();
};

/** How many photos a finished batch visibly changed. */
export const countBatchEdits = async (id: number) => {
  const { count, isTooLarge } = await invoke<{ count: number; isTooLarge: boolean }>('count_batch_edits', { id });
  if (count && isTooLarge)
    toast.warn(i18n.t('library.batchEdits.tooLarge'), { toastId: `batch-${id}`, autoClose: false });
  return count;
};

/** Undoes or redoes the batches in this order. */
export const swapBatches = (ids: number[], undo: boolean) =>
  invoke<SwapReport | null>('swap_batch_edits', { ids, undo });

/** Null stands for a batch that the backend no longer has. */
export const showSwapReport = (reports: Array<SwapReport | null>) => {
  if (reports.includes(null)) toast.error(i18n.t('library.batchEdits.gone'));
  const skipped = Math.max(0, ...reports.map((report) => report?.skipped ?? 0));
  if (skipped) toast.info(i18n.t('library.batchEdits.skipped', { count: skipped }));
  const valuesOnly = Math.max(0, ...reports.map((report) => report?.valuesOnly ?? 0));
  const restored = reports.flatMap((report) => report?.restored ?? []);
  reportUnsaved(
    unsavedEdits(reports.flatMap((report) => report?.failed ?? [])),
    restored,
    undefined,
    skipped + valuesOnly,
  );
};

const swap = async (id: number, paths: string[], undo: boolean) => {
  try {
    await settleEditor();
  } catch (err) {
    toast.error(i18n.t('library.navigator.failed', { err: errorText(err) }));
    return false;
  }
  const seen = useEditorStore.getState().adjustments;
  const report = await queuePhotosWrite(paths, () => swapBatches([id], undo));
  if (!report) {
    showSwapReport([null]);
    return NOTHING_STEPPED;
  }
  const { restored, valuesOnly, failed } = report;
  await followSwap(restored, id, undo, seen);
  showSwapReport([report]);
  if (restored.length || valuesOnly) return true;
  return failed.length ? false : NOTHING_STEPPED;
};

const batchChange = (
  action: keyof typeof LABELS,
  paths: string[],
  count: () => number,
  step: (undo: boolean) => Promise<unknown>,
): LibraryChange => ({
  pastePaths: action === 'paste' ? paths : undefined,
  get label() {
    return LABELS[action](count());
  },
  undo: () => holdResults(paths, step(true)),
  redo: () => holdResults(paths, step(false)),
});

/**
 * For an import, which can find nothing to change or be cancelled: the step comes once its batch is done.
 * `at` is when it began. Null when it changed no photo.
 */
export const recordBatchEdit = async (
  action: keyof typeof LABELS,
  paths: string[],
  { id, at }: Pick<BatchEdit, 'id' | 'at'>,
): Promise<LibraryChange | null> => {
  const counting = paths.length ? countBatchEdits(id) : 0;
  const count = await Promise.resolve(counting).catch(console.error);
  if (!count) return null;
  const change = batchChange(
    action,
    paths,
    () => count,
    (undo) => swap(id, paths, undo),
  );
  recordLibraryChange(change, at);
  return change;
};

/** Null when only the photo open in the Editor changes and gets a step there (`hasEditorStep`). */
export const startBatchEdit = (
  action: keyof typeof LABELS,
  paths: string[],
  hasEditorStep = true,
): BatchEdit | null => {
  const image = photoEditorImage();
  if (hasEditorStep && useUIStore.getState().activeView === 'editor' && paths.every((path) => path === image?.path))
    return null;
  const id = nextBatchId();
  let count = paths.length;
  let done: Promise<void> = Promise.resolve();
  const step = async (undo: boolean) => {
    await done;
    return count ? swap(id, paths, undo) : NOTHING_STEPPED;
  };
  const change = batchChange(action, paths, () => count, step);
  recordLibraryChange(change);
  flushEditorDraftForImage(image);
  const finish = (work: Promise<unknown>) =>
    (done = work
      .catch(() => {})
      .then(settleEditor)
      .catch(() => {})
      .then(async () => {
        count = await countBatchEdits(id);
        if (!count) forgetLibraryChange(change);
      })
      .catch(console.error));
  return { id, at: useLibraryHistory.getState().past.at(-1)!.at, change, finish };
};

/** While a rename of the photo runs, its file may be gone from the old name. */
const readAfterRename = (path: string) => readAfterPhotoWrites(path, () => readFile(path));

/** The open photo and its steps take the values in that the user did not change since. That is no step of its own. */
const showWritten = (path: string, file: Adjustments, take: Take) => {
  const { selectedImage } = useEditorStore.getState();
  // Left meanwhile, also for another photo: it went into the cache as it was before.
  if (selectedImage?.path !== path) globalImageCache.delete(path);
  if (selectedImage?.path !== path || isAwaitingRecipe(useEditorStore.getState())) return;
  debouncedSetHistory.flush();
  const { adjustments, history } = useEditorStore.getState();
  followResets(history);
  const land = (step: Adjustments) => {
    const next = take(step);
    return next === step ? step : replaceStep(path, step, next);
  };
  const next = land(adjustments);
  const steps = history.map((step) => step && land(step));
  markEditorDraftLoaded(path, file);
  if (next === adjustments && steps.every((step, index) => step === history[index])) return;
  markWrittenAdjustment(path, take);
  useEditorStore.setState({ adjustments: next, history: steps });
};

const readWritten = async (path: string) => adjustmentsFromMetadata((await readFile(path)).adjustments);

/** For a command outside the queue: a photo that was opened before its write shows the result, below the edits made since. */
export const followWritten = (paths: string[], askedAt = timeNow()) => {
  outdateReads(paths);
  paths.forEach((path) => globalImageCache.delete(path));
  const { adjustments: seen } = useEditorStore.getState();
  const path = isAwaitingRecipe(useEditorStore.getState()) ? undefined : photoEditorImage()?.path;
  const isSaved = !!path && isEditorDraftSaved(path);
  const before = isSaved ? seen : path && knownFileState(path);
  for (const other of paths) {
    if (other === path && before) continue;
    if (isHeldForImport(other) || valuesOnTheWay(other).length) noteWritten(other, readWritten, askedAt);
  }
  if (!path || !before || !paths.includes(path)) return;
  const shown = noteShown(path);
  const isOwn = holds([seen, ...valuesOnTheWay(path)]);
  const had = (key: string, value: unknown) => shown.had(key, value) || isOwn(key, value);
  const written = noteWritten(path, readWritten, askedAt, (now, file, asked) => {
    const take = takeWritten(before, file, had, asked);
    showWritten(now, file, take);
    return take;
  });
  const reading = isSaved ? readOpenPhotoAgain(path, seen, readAfterRename) : Promise.resolve(false);
  void reading
    .then((isShown) => (isShown ? undefined : written.catchUp()))
    .catch(console.error)
    .finally(() => {
      written.close();
      shown.end();
    });
};

/**
 * Sends the command after the earlier saves of all its photos. `holdsSaves` also keeps their later
 * saves back until the command is done; commands that refuse a photo changed meanwhile don't need it.
 * `onWritten` then lets each photo be opened as soon as the command has written it. Without
 * `holdsSaves`, all can be opened at once, and `onWritten` brings the result into the Editor.
 */
export const sendBatchEdit = <T>(
  edit: Pick<BatchEdit, 'id'> | null,
  paths: string[],
  send: (batch: { paths: string[]; batches?: BatchMark[]; onWritten?: Channel<string[]> }) => Promise<T>,
  holdsSaves = false,
): Promise<T> => {
  prepareEditorDraftsForBatch(paths);
  const askedAt = timeNow();
  // After a rename meanwhile, the queue gives the new paths.
  const run = (paths: string[], onWritten?: Channel<string[]>) =>
    send({ paths, ...(edit && { batches: [{ id: edit.id, undone: false }] }), ...(onWritten && { onWritten }) });
  if (!holdsSaves)
    return queuePhotosWrite<string[] | undefined>(paths, (now) => Promise.resolve(now)).then(
      // Nothing is left when all photos were deleted meanwhile.
      (now) => (now ? run(now, new Channel<string[]>((written) => followWritten(written, askedAt))) : (undefined as T)),
    );
  return queuePhotosWrite(paths, (now, landed) =>
    run(now, now.length > 1 ? new Channel<string[]>((written) => written.forEach(landed)) : undefined),
  );
};

/** Runs the batch's change of the open photo as one Editor step that belongs to the batch. */
export const joinBatchEdit = (edit: Pick<BatchEdit, 'id' | 'at'> | null, update: () => void) => {
  if (!edit) return update();
  debouncedSetHistory.flush();
  const { adjustments: before, history: earlier } = useEditorStore.getState();
  // The backend's values for the same step arrive later: keep one step.
  const isAmending = isBatchState(edit.id, false, before);
  if (!isAmending && earlier.some((entry) => isBatchState(edit.id, false, entry))) return update();
  update();
  debouncedSetHistory.flush();
  const { adjustments, selectedImage } = useEditorStore.getState();
  if (adjustments === before || !selectedImage) return;
  if (!isAmending) markBatchEdit(before, { id: edit.id, undone: true });
  markBatchEdit(adjustments, { id: edit.id, undone: false });
  markBatchAdjustment(selectedImage.path, adjustments);
  useEditorStore.setState(({ history, historyDetails, historyLabels, historySteps, historyIndex }) => {
    const index = isAmending ? historyIndex - 1 : historyIndex;
    return {
      history: [...history.slice(0, index), adjustments],
      historyDetails: historyDetails.slice(0, index + 1),
      historyLabels: historyLabels.slice(0, index + 1),
      historySteps: [...historySteps.slice(0, index), { ...historySteps[index], time: edit.at }],
      historyIndex: index,
    };
  });
  flushEditorDraftForImage(selectedImage);
};

/** For an Undo button that stays: also undoes a batch that isn't the newest step any more. */
export const undoBatchEdit = async ({ change }: BatchEdit) => {
  if (nextLibraryUndo() === change) return undoLibraryChange(change);
  const { past, future } = useLibraryHistory.getState();
  if (future.some((undone) => undone.change === change)) return;
  // Forgotten, for example by a rename: another photo can have the path now.
  if (!past.some((recorded) => recorded.change === change)) {
    toast.error(i18n.t('library.batchEdits.gone'));
    return;
  }
  forgetLibraryChange(change);
  await change.undo();
};
