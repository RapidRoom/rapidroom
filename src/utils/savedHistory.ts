// RapidRoom's portable History (#306): the Editor's in-memory history (editHistory.ts and the
// editor store) is saved to `<photo>.rrhistory` beside the sidecar, together with named snapshots.
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { v4 as uuid } from 'uuid';
import { normalizeLoadedAdjustments, type Adjustments } from './adjustments';
import { describeHistoryChange, initialHistoryDetails, sameAdjustmentValue, type HistoryDetails } from './editHistory';
import { debouncedSetHistory, useEditorStore } from '../store/useEditorStore';
import { Invokes } from '../types/invokes';

export const MAX_SNAPSHOTS = 20;
const MAX_SNAPSHOT_NAME = 120;

export interface HistorySnapshot {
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
export interface HistoryRead {
  history: SavedHistory | null;
  warning: string | null;
  writable: boolean;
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
  /** Step ids at the last save, to count steps dropped from the front by the 50-step cap. */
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
  editor: { history: Adjustments[]; historyDetails: Array<HistoryDetails | null>; historyIndex: number },
  saved: Pick<SavedHistoryState, 'snapshots' | 'compacted' | 'stepIds'>,
  adjustments: Adjustments,
): SavedHistory | null {
  if (!sameAdjustmentValue(editor.history[editor.historyIndex], adjustments)) return null;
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
  const dropped = saved.stepIds.indexOf(steps[0].id);
  return {
    version: 1,
    currentStepId: steps[editor.historyIndex].id,
    compactedSteps: saved.compacted + Math.max(0, dropped),
    steps,
    snapshots: saved.snapshots,
  };
}

/** Read the photo's `.rrhistory` once its root adjustments are in the Editor. */
export async function loadSavedHistory(path: string): Promise<void> {
  useSavedHistoryStore.setState(empty(path));
  let read: HistoryRead;
  try {
    read = await invoke<HistoryRead>(Invokes.ReadEditHistory, { path });
  } catch (error) {
    if (useSavedHistoryStore.getState().path === path)
      useSavedHistoryStore.setState({ warning: `History could not be loaded: ${error}` });
    return;
  }
  const editor = useEditorStore.getState();
  if (useSavedHistoryStore.getState().path !== path || editor.selectedImage?.path !== path) return;
  const { history } = read;
  const index = history ? history.steps.findIndex((step) => step.id === history.currentStepId) : -1;
  const restorable =
    history &&
    index >= 0 &&
    editor.history.length <= 1 &&
    sameAdjustmentValue(normalizeLoadedAdjustments(history.steps[index].adjustments), editor.adjustments);
  if (restorable) {
    useEditorStore.setState({
      history: history.steps.map((step) => normalizeLoadedAdjustments(step.adjustments)),
      historyDetails: history.steps.map(({ id, label, actor, timestamp, changedKeys, display, source }) => ({
        id,
        label,
        actor,
        timestamp,
        changedKeys,
        ...(display ? { display } : {}),
        ...(source ? { source } : {}),
      })),
      historyIndex: index,
    });
  }
  // A history edited outside RapidRoom keeps its named snapshots; only its steps are stale.
  useSavedHistoryStore.setState({
    warning: read.warning,
    writable: read.writable,
    snapshots: history?.snapshots ?? [],
    compacted: restorable ? history.compactedSteps : 0,
    stepIds: restorable ? history.steps.map((step) => step.id) : [],
  });
}

/**
 * The Editor autosave for one photo: the sidecar plus its History when the History is loaded,
 * writable and its current step is the state being saved. Serialized when the save is queued.
 */
export function editorDraftWrite(path: string, adjustments: Adjustments): () => Promise<unknown> {
  const saved = useSavedHistoryStore.getState();
  let history: SavedHistory | null = null;
  if (saved.path === path && saved.writable && useEditorStore.getState().selectedImage?.path === path) {
    flushingForSave = true;
    try {
      debouncedSetHistory.flush();
    } finally {
      flushingForSave = false;
    }
    history = serializeHistory(useEditorStore.getState(), useSavedHistoryStore.getState(), adjustments);
  }
  if (!history) return () => invoke(Invokes.SaveMetadataAndUpdateThumbnail, { path, adjustments });
  const stepIds = history.steps.map((step) => step.id);
  const compacted = history.compactedSteps;
  useSavedHistoryStore.setState({ stepIds, compacted });
  const request = history;
  return async () => {
    const result = await invoke<HistorySaveReport>(Invokes.SaveMetadataAndEditHistory, {
      path,
      adjustments,
      history: request,
    });
    if (useSavedHistoryStore.getState().path === path)
      useSavedHistoryStore.setState({
        warning: result.historyWarning,
        ...(result.history ? { compacted: result.history.compactedSteps } : {}),
      });
    return result;
  };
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
  if (!snapshot) return;
  debouncedSetHistory.flush();
  const adjustments = normalizeLoadedAdjustments(structuredClone(snapshot.adjustments));
  const editor = useEditorStore.getState();
  editor.pushHistory(adjustments, `Snapshot: ${snapshot.name}`);
  editor.setEditor({ adjustments });
}

/** Before a background AI result lands: record any pending user step first. */
export function beginAiCompletion(): Adjustments {
  debouncedSetHistory.flush();
  return useEditorStore.getState().adjustments;
}

/** One atomic assistant step for a background AI result, not one per progress event. */
export function recordAiCompletion(before: Adjustments) {
  const editor = useEditorStore.getState();
  if (sameAdjustmentValue(before, editor.adjustments)) return;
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
