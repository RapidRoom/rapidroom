// RapidRoom's portable History (#306): the Editor's in-memory history (editHistory.ts and the
// editor store) is saved to `<photo>.rrhistory` beside the sidecar, together with named snapshots.
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { v4 as uuid } from 'uuid';
import { normalizeLoadedAdjustments, type Adjustments } from './adjustments';
import { describeHistoryChange, initialHistoryDetails, sameAdjustmentValue, type HistoryDetails } from './editHistory';
import {
  debouncedSetHistory,
  seedPersistedHistory,
  takeHistoryRecord,
  trimHistory,
  useEditorStore,
} from '../store/useEditorStore';
import { Invokes } from '../types/invokes';
import { queuePhotoWrite } from './photoWriteQueue';
import { batchesOf, markBatchEdit, setLoadedBatches, type BatchMark } from './autoSyncBatch';
import { keepStrokesOfStep } from './rapidroom/objectStrokes';
import { landInStep, replaceStep } from './rapidroom/replaceStep';
import {
  followResets,
  noteSaveMade,
  noteWaitingEdit,
  timeNow,
  writtenForm,
  type Take,
  type WaitingEdit,
} from './rapidroom/writtenMeanwhile';

export const MAX_SNAPSHOTS = 20;
const MAX_SNAPSHOT_NAME = 120;
/** 2.12 and older refuse a file with more steps. The Editor keeps more of them while the app runs. */
const MAX_FILE_STEPS = 50;
/** How many undone steps the file keeps when it can't hold all, so that Undo and Redo both go on from it. */
const FILE_REDO_STEPS = 24;

interface HistorySnapshot {
  id: string;
  name: string;
  createdAt: number;
  adjustments: Adjustments;
}
export interface SavedHistory {
  version: number;
  currentStepId: string;
  compactedSteps: number;
  steps: Array<HistoryDetails & { id: string; adjustments: Adjustments }>;
  snapshots: HistorySnapshot[];
}
interface HistoryRead {
  history: SavedHistory | null;
  warning: string | null;
  writable: boolean;
  batches?: BatchMark[];
}
interface HistorySaveReport {
  history: SavedHistory | null;
  adjustments: Adjustments;
  historyWarning: string | null;
}

interface SavedHistoryState {
  /** The photo whose saved History this is; null until it has been read. */
  path: string | null;
  snapshots: HistorySnapshot[];
  compacted: number;
  warning: string | null;
  /** False while loading, and when the file is unreadable or from a newer RapidRoom. */
  writable: boolean;
  /** Step ids at the last save, to count steps that the limit in memory dropped since. */
  stepIds: string[];
}

const empty = (path: string | null): SavedHistoryState => ({
  path,
  snapshots: [],
  compacted: 0,
  warning: null,
  writable: false,
  stepIds: [],
});

export const useSavedHistoryStore = create<SavedHistoryState>(() => empty(null));

let flushingForSave = false;
/** True while a save flushes the pending History push; that step is already in the save. */
export const isFlushingForSave = () => flushingForSave;

let applyingLoadedHistory = false;
/** True while `loadSavedHistory` publishes loaded disk state; opening a photo never writes it. */
export const isApplyingLoadedHistory = () => applyingLoadedHistory;

let deferredCacheMismatchPath: string | null = null;
/** True when a cache-hit load kept History read-only because cached adjustments were not yet verified against disk. */
export const hasDeferredCacheHistoryMismatch = (path: string) => deferredCacheMismatchPath === path;

export interface LoadSavedHistoryOptions {
  catalogBase?: Adjustments;
  /** True while cached adjustments have not yet been verified against disk metadata. */
  unverifiedCache?: boolean | (() => boolean);
}

let loadGeneration = 0;

/**
 * How many steps in memory the file lacks, or null when the two are not the same History. The file can have
 * dropped steps anywhere to stay small, and memory can have lost the oldest ones to its own limit.
 */
function stepsMissingInFile(historyDetails: Array<HistoryDetails | null>, steps: SavedHistory['steps']): number | null {
  if (historyDetails.length <= 1) return null;
  const places = new Map(historyDetails.map((details, index) => [details?.id, index]));
  const found = steps.map((step) => places.get(step.id) ?? -1);
  const first = found.findIndex((place) => place >= 0);
  if (first < 0 || (first > 0 && found[first] > 0)) return null;
  const shared = found.slice(first);
  if (shared.some((place, i) => place < 0 || (i > 0 && place <= shared[i - 1]))) return null;
  return historyDetails.length - shared.length;
}

// Bound by UTF-8 bytes, without splitting a Unicode scalar value.
function boundedLabel(label: string): string {
  let result = '';
  const encoder = new TextEncoder();
  for (const character of label) {
    if (encoder.encode(result + character).length > 240) break;
    result += character;
  }
  return result;
}

const boundedName = (name: string) => [...name.trim()].slice(0, MAX_SNAPSHOT_NAME).join('');

export function serializeHistory(
  editor: { history: (Adjustments | null)[]; historyDetails: Array<HistoryDetails | null>; historyIndex: number },
  saved: Pick<SavedHistoryState, 'snapshots' | 'compacted' | 'stepIds'>,
  adjustments: Adjustments,
): SavedHistory | null {
  if (!sameAdjustmentValue(editor.history[editor.historyIndex], adjustments)) return null;
  if (!editor.history.every((step): step is Adjustments => step !== null)) return null;
  const steps = editor.history.map((value, index) => {
    const details = editor.historyDetails[index] ?? initialHistoryDetails();
    return {
      id: details.id ?? uuid(),
      label: boundedLabel(details.label),
      actor: details.actor,
      timestamp: details.timestamp,
      changedKeys: details.changedKeys.slice(0, 64),
      ...(details.display ? { display: details.display } : {}),
      ...(details.source ? { source: details.source } : {}),
      adjustments: value,
    };
  });
  // The initial state stays at the front, so what is gone is missing behind it.
  const ids = new Set(steps.map((step) => step.id));
  const lastKept = saved.stepIds.findLastIndex((id) => ids.has(id));
  const dropped = saved.stepIds.slice(0, Math.max(0, lastKept)).filter((id) => !ids.has(id)).length;
  return {
    version: 1,
    currentStepId: steps[editor.historyIndex].id,
    compactedSteps: saved.compacted + dropped,
    steps,
    snapshots: saved.snapshots,
  };
}

/** What the file can hold of it: the initial state and the steps around the current one, up to the newest. */
export function historyForFile(history: SavedHistory): SavedHistory {
  const { steps } = history;
  const dropped = steps.length - MAX_FILE_STEPS;
  if (dropped <= 0) return history;
  const kept = MAX_FILE_STEPS - 1;
  const current = steps.findIndex((step) => step.id === history.currentStepId);
  const first = Math.min(Math.max(1, current + FILE_REDO_STEPS - kept + 1), steps.length - kept);
  return {
    ...history,
    compactedSteps: history.compactedSteps + dropped,
    steps: [steps[0], ...steps.slice(first, first + kept)],
  };
}

/** Read the photo's `.rrhistory` once its root adjustments are in the Editor. */
export async function loadSavedHistory(path: string, options?: LoadSavedHistoryOptions): Promise<void> {
  const generation = ++loadGeneration;
  const loaded = options?.catalogBase ?? useEditorStore.getState().adjustments;
  setLoadedBatches(undefined);
  deferredCacheMismatchPath = null;
  applyingLoadedHistory = true;
  try {
    useSavedHistoryStore.setState(empty(path));
  } finally {
    applyingLoadedHistory = false;
  }
  let read: HistoryRead;
  try {
    read = await invoke<HistoryRead>(Invokes.ReadEditHistory, { path });
  } catch (error) {
    if (generation === loadGeneration && useSavedHistoryStore.getState().path === path)
      useSavedHistoryStore.setState({ warning: `History could not be loaded: ${error}` });
    return;
  }
  const editor = useEditorStore.getState();
  if (
    generation !== loadGeneration ||
    useSavedHistoryStore.getState().path !== path ||
    editor.selectedImage?.path !== path
  )
    return;
  const { history } = read;
  // Resolve the portable history before adding lazy catalog steps to the same undo stack.
  if (!history && options?.catalogBase && editor.history[0] === options.catalogBase)
    seedPersistedHistory(path, options.catalogBase);
  const index = history ? history.steps.findIndex((step) => step.id === history.currentStepId) : -1;
  const diskCurrent = history && index >= 0 ? normalizeLoadedAdjustments(history.steps[index].adjustments) : null;
  const isFromDisk = !options?.unverifiedCache || (diskCurrent && sameAdjustmentValue(diskCurrent, loaded));
  if (read.batches && isFromDisk) setLoadedBatches({ path, adjustments: loaded, batches: read.batches });
  const restorable = Boolean(
    history &&
    index >= 0 &&
    editor.history.length <= 1 &&
    diskCurrent &&
    sameAdjustmentValue(diskCurrent, editor.adjustments),
  );
  const missingInFile =
    !restorable && history && index >= 0 ? stepsMissingInFile(editor.historyDetails, history.steps) : null;
  const matched = missingInFile !== null;
  const mergeable = Boolean(
    !restorable &&
    !matched &&
    history &&
    index >= 0 &&
    editor.history.length > 1 &&
    diskCurrent &&
    sameAdjustmentValue(diskCurrent, editor.history[0]),
  );
  const isUnverifiedCache =
    typeof options?.unverifiedCache === 'function' ? options.unverifiedCache() : Boolean(options?.unverifiedCache);
  const unreconciledDiskSteps = Boolean(
    !restorable && !matched && !mergeable && history && index >= 0 && (editor.history.length > 1 || isUnverifiedCache),
  );
  if (unreconciledDiskSteps && isUnverifiedCache && editor.history.length <= 1 && read.writable) {
    deferredCacheMismatchPath = path;
  }
  const toStepDetails = ({
    id,
    label,
    actor,
    timestamp,
    changedKeys,
    display,
    source,
  }: SavedHistory['steps'][number]) => ({
    id,
    label,
    actor,
    timestamp,
    changedKeys,
    ...(display ? { display } : {}),
    ...(source ? { source } : {}),
  });

  applyingLoadedHistory = true;
  try {
    if (restorable && history) {
      useEditorStore.setState({
        // The current entry stays the object that the Editor shows, so that later edits find it.
        history: history.steps.map((step, i) =>
          i === index ? editor.adjustments : normalizeLoadedAdjustments(step.adjustments),
        ),
        historyDetails: history.steps.map(toStepDetails),
        historyLabels: history.steps.map((s) => s.label),
        historySteps: history.steps.map(() => ({})),
        historyIndex: index,
      });
    } else if (mergeable && history) {
      const diskPrefix = history.steps.slice(0, index + 1);
      const mergedHistory = [
        ...diskPrefix.slice(0, index).map((step) => normalizeLoadedAdjustments(step.adjustments)),
        ...editor.history,
      ];
      const mergedDetails = [...diskPrefix.map(toStepDetails), ...editor.historyDetails.slice(1)];
      useEditorStore.setState(
        trimHistory({
          history: mergedHistory,
          historyDetails: mergedDetails,
          historyLabels: mergedDetails.map((s) => s?.label ?? ''),
          historySteps: mergedDetails.map(() => ({})),
          historyIndex: index + editor.historyIndex,
        }),
      );
    }
    const sameHistory = Boolean(restorable || matched || mergeable);
    // A history edited outside RapidRoom keeps its named snapshots; only its steps are stale.
    // An unreconciled multi-step local history stays read-only so a full write never drops saved steps.
    useSavedHistoryStore.setState({
      warning: unreconciledDiskSteps
        ? (read.warning ?? 'History could not be reconciled with saved steps; saved History is read-only.')
        : read.warning,
      writable: unreconciledDiskSteps ? false : read.writable,
      snapshots: history?.snapshots ?? [],
      // The file counts steps that it dropped; those still in memory are not gone, and go into it again.
      compacted: sameHistory && history ? Math.max(0, history.compactedSteps - (missingInFile ?? 0)) : 0,
      stepIds: sameHistory && history ? history.steps.map((step) => step.id) : [],
    });
  } finally {
    applyingLoadedHistory = false;
  }
}

/** The photo's History for a save, when it is loaded, writable and its current step is the state being saved. */
function historyToSave(path: string, adjustments: Adjustments): SavedHistory | null {
  const saved = useSavedHistoryStore.getState();
  if (saved.path !== path || !saved.writable || useEditorStore.getState().selectedImage?.path !== path) return null;
  flushingForSave = true;
  try {
    debouncedSetHistory.flush();
  } finally {
    flushingForSave = false;
  }
  const history = serializeHistory(useEditorStore.getState(), useSavedHistoryStore.getState(), adjustments);
  if (history)
    useSavedHistoryStore.setState({
      stepIds: history.steps.map((step) => step.id),
      compacted: history.compactedSteps,
    });
  return history && historyForFile(history);
}

/** What an import needs to save the Editor's edit before it changes the photo (#1184). */
export const unsavedDraft = (path: string, adjustments: Adjustments) => ({
  history: historyToSave(path, adjustments),
  ...batchesOf(adjustments, path),
});

/**
 * The Editor autosave for one photo: the sidecar plus its History (`historyToSave`).
 * Serialized when the save is queued.
 */
export function editorDraftWrite(
  path: string,
  adjustments: Adjustments,
  waited?: WaitingEdit,
): (target?: string) => Promise<unknown> {
  const history = historyToSave(path, adjustments);
  const { selectedImage, history: steps, historyIndex } = useEditorStore.getState();
  const reset = followResets([...(selectedImage?.path === path ? steps.slice(0, historyIndex + 1) : []), adjustments]);
  const record = {
    ...takeHistoryRecord(adjustments),
    ...batchesOf(adjustments, path),
  };
  const { writtenSince, end } = noteSaveMade(path, adjustments, waited);
  const send = (target: string, take: Take = (values) => values) => {
    const saved = take(adjustments);
    // The backend leaves the save as it is then, also when Auto writes the photo before its turn (#1376).
    const isReset = reset?.savedAt === Infinity && { isReset: true };
    if (!history)
      return invoke(Invokes.SaveMetadataAndUpdateThumbnail, {
        path: target,
        adjustments: saved,
        ...record,
        ...isReset,
      });
    const steps = history.steps.map((step) => ({ ...step, adjustments: take(step.adjustments) }));
    return invoke<HistorySaveReport>(Invokes.SaveMetadataAndEditHistory, {
      path: target,
      adjustments: saved,
      history: { ...history, steps },
      ...record,
      ...isReset,
    }).then((result) => {
      if (useSavedHistoryStore.getState().path === path)
        useSavedHistoryStore.setState({ warning: result.historyWarning });
      return result;
    });
  };
  return (target = path) => {
    const sent: Promise<unknown> = writtenSince(target)?.then((take) => send(target, take)) ?? send(target);
    sent.then(
      () => {
        if (reset?.savedAt === Infinity) reset.savedAt = timeNow();
        end(writtenForm(adjustments));
      },
      () => end(),
    );
    return sent;
  };
}

/** Null when the Editor does not hold the photo's saved History: then `clearHistoryFile`. */
export function clearSavedHistory(path: string): Promise<unknown> | null {
  const saved = useSavedHistoryStore.getState();
  const editor = useEditorStore.getState();
  if (saved.path !== path || !saved.writable || editor.selectedImage?.path !== path) return null;
  useSavedHistoryStore.setState({ compacted: 0, stepIds: [] });
  return queuePhotoWrite(path, editorDraftWrite(path, editor.adjustments));
}

/** Leaves only the step that the photo is at, without the Editor. Call it in the photo's turn. */
export async function clearHistoryFile(path: string): Promise<void> {
  const { history, writable } = await invoke<HistoryRead>(Invokes.ReadEditHistory, { path });
  const current = history?.steps.find((step) => step.id === history.currentStepId);
  if (!writable || !history || !current || history.steps.length < 2) return;
  const { writtenSince, end } = noteSaveMade(path, current.adjustments, {
    ...noteWaitingEdit(path),
    known: current.adjustments,
    earlier: undefined,
  });
  try {
    const saved = await invoke<{ adjustments: Adjustments }>(Invokes.LoadMetadata, { path });
    // Edited elsewhere since: the Editor does not show that History, and replaces it at the next edit.
    if (
      !sameAdjustmentValue(
        normalizeLoadedAdjustments(saved.adjustments),
        normalizeLoadedAdjustments(current.adjustments),
      )
    )
      return;
    const take = await writtenSince(path);
    const adjustments = take ? take(current.adjustments) : current.adjustments;
    const { historyWarning } = await invoke<HistorySaveReport>(Invokes.SaveMetadataAndEditHistory, {
      path,
      adjustments,
      history: { ...history, compactedSteps: 0, steps: [{ ...current, adjustments }] },
    });
    if (historyWarning) throw new Error(historyWarning);
  } finally {
    end();
  }
}

export function createHistorySnapshot(name: string) {
  const bounded = boundedName(name);
  const { snapshots } = useSavedHistoryStore.getState();
  if (!bounded || snapshots.length >= MAX_SNAPSHOTS) return;
  debouncedSetHistory.flush();
  useSavedHistoryStore.setState({
    snapshots: [
      ...snapshots,
      {
        id: uuid(),
        name: bounded,
        createdAt: Date.now(),
        adjustments: structuredClone(useEditorStore.getState().adjustments),
      },
    ],
  });
}

export function renameHistorySnapshot(id: string, name: string) {
  const bounded = boundedName(name);
  if (!bounded) return;
  useSavedHistoryStore.setState((state) => ({
    snapshots: state.snapshots.map((snapshot) => (snapshot.id === id ? { ...snapshot, name: bounded } : snapshot)),
  }));
}

export function deleteHistorySnapshot(id: string) {
  useSavedHistoryStore.setState((state) => ({
    snapshots: state.snapshots.filter((snapshot) => snapshot.id !== id),
  }));
}

/** Restoring adds an editable step; the snapshot itself never changes. */
export function restoreHistorySnapshot(id: string) {
  const snapshot = useSavedHistoryStore.getState().snapshots.find((item) => item.id === id);
  const editor = useEditorStore.getState();
  if (!snapshot || !editor.selectedImage?.isReady || editor.selectedImage.path !== useSavedHistoryStore.getState().path)
    return;
  debouncedSetHistory.flush();
  const adjustments = normalizeLoadedAdjustments(structuredClone(snapshot.adjustments));
  editor.setEditor({ adjustments });
  editor.pushHistory(adjustments, `Snapshot: ${snapshot.name}`);
}

/** Before a background AI result lands: record any pending user step first. */
export function beginAiCompletion(): Adjustments {
  debouncedSetHistory.flush();
  return useEditorStore.getState().adjustments;
}

/** While these stay the same, a save fills an empty AI mask with its earlier result (`reconcile_ai_results`). */
const MASK_REQUEST_KEYS = ['startX', 'startY', 'endX', 'endY', 'prompt', 'parts'];
const findSubMask = (adjustments: Adjustments, id: string) =>
  adjustments.masks?.flatMap((mask) => mask.subMasks).find((subMask) => subMask.id === id);

/**
 * Puts an AI result into the current step when that added these masks or asked for them, so that no Undo
 * stops at an empty mask that the saved edit has with its result. `before` is the edit without the result.
 */
export function landInAskingStep(before: Adjustments, subMaskIds: string[]): boolean {
  const { adjustments, history, historyIndex } = useEditorStore.getState();
  const earlier = history[historyIndex - 1];
  if (!earlier || history[historyIndex] !== before || adjustments === before || !subMaskIds.length) return false;
  const isAskedHere = subMaskIds.every((id) => {
    const [then, now] = [earlier, before].map((step) => findSubMask(step, id));
    return (
      now &&
      (!then || MASK_REQUEST_KEYS.some((key) => !sameAdjustmentValue(then.parameters?.[key], now.parameters?.[key])))
    );
  });
  if (!isAskedHere) return false;
  landInStep(before);
  return true;
}

/** Drops the two newest steps when the second only took back the first: an Undo between them leads nowhere. */
export function dropStepTakenBack() {
  debouncedSetHistory.flush();
  const { adjustments, history, historyIndex, selectedImage } = useEditorStore.getState();
  const index = historyIndex - 2;
  const earlier = history[index];
  if (!earlier || history[historyIndex] !== adjustments || !sameAdjustmentValue(earlier, adjustments)) return;
  replaceStep(selectedImage?.path, earlier, adjustments);
  keepStrokesOfStep(history[index + 1], adjustments);
  useEditorStore.setState(({ historyDetails, historyLabels, historySteps }) => ({
    history: [...history.slice(0, index), adjustments],
    historyDetails: historyDetails.slice(0, index + 1),
    historyLabels: historyLabels.slice(0, index + 1),
    historySteps: historySteps.slice(0, index + 1),
    historyIndex: index,
  }));
}

/** One atomic assistant step for a background AI result, not one per progress event. */
export function recordAiCompletion(before: Adjustments, subMaskIds: string[] = []) {
  const editor = useEditorStore.getState();
  if (sameAdjustmentValue(before, editor.adjustments) || landInAskingStep(before, subMaskIds)) return;
  // It finishes what the batch asked for: Library undo must not take the save for a later edit.
  const { batches } = batchesOf(before, editor.selectedImage?.path);
  batches?.forEach((mark) => markBatchEdit(editor.adjustments, mark));
  editor.pushHistory(editor.adjustments, {
    ...describeHistoryChange(before, editor.adjustments, 'assistant'),
    label: 'AI: Background completion',
    display: undefined,
  });
}

/** The edit was saved but its History step was not (unreadable, newer or oversized `.rrhistory`). */
export function showHistoryWarning(path: string, warning: string) {
  if (useSavedHistoryStore.getState().path === path) useSavedHistoryStore.setState({ warning });
  // One sticky toast per distinct message, not one per photo of a library batch.
  toast.warning(warning, { autoClose: false, toastId: warning });
}
