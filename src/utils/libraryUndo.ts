import { createElement } from 'react';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import ActionToast from '../components/ui/ActionToast';
import { debouncedSetHistory } from '../store/useEditorStore';
import { askedAt, dropNewestWaiting, newestWaitingAt } from './rapidroom/pendingValues';

export interface LibraryChange {
  label: string;
  movesFiles?: boolean;
  undo(): Promise<unknown>;
  redo(): Promise<unknown>;
}

interface RecordedChange {
  change: LibraryChange;
  at: number;
  undoneAt?: number;
}

export interface LibraryHistory {
  past: RecordedChange[];
  future: RecordedChange[];
}

const HISTORY_LIMIT = 100;
const TOAST_ID = 'library-undo';

export const useLibraryHistory = create<LibraryHistory>(() => ({ past: [], future: [] }));
/** Returned by an undo or redo that had nothing left to change: the step is used up, without a toast. */
export const NOTHING_STEPPED = 'nothing';
let isStepping = false;
let recordings = 0;

export const recordLibraryChange = (change: LibraryChange) => {
  debouncedSetHistory.flush();
  recordings += 1;
  useLibraryHistory.setState(({ past }) => ({
    // A change that waited for values comes before what the user did meanwhile.
    past: [...past, { change, at: askedAt() }].sort((a, b) => a.at - b.at).slice(-HISTORY_LIMIT),
    future: [],
  }));
};

export const forgetLibraryChange = (change: LibraryChange) =>
  useLibraryHistory.setState(({ past }) => ({ past: past.filter((recorded) => recorded.change !== change) }));

export const forgetLibraryChanges = () => useLibraryHistory.setState({ past: [], future: [] });

/** After a step that moves files ended differently than before: later steps name files that are elsewhere. */
export const forgetUndoneChanges = () => useLibraryHistory.setState({ future: [] });

export const nextLibraryUndo = () => useLibraryHistory.getState().past.at(-1)?.change ?? null;

export const nextLibraryRedo = () => useLibraryHistory.getState().future.at(-1)?.change ?? null;

/** Whether the user's newest action still waits for values, so that it isn't recorded yet. */
const isNewestWaiting = (recordedAt = 0) => (newestWaitingAt() ?? -1) >= recordedAt;

export const canUndoLibraryChange = () => nextLibraryUndo() !== null || isNewestWaiting();

const reachable = (recorded: RecordedChange | undefined, fromEditor: boolean) =>
  recorded && !(fromEditor && recorded.change.movesFiles) ? recorded : undefined;

export const libraryTimeline = ({ past, future }: LibraryHistory, fromEditor = false) => {
  const newest = future[0]?.at ?? past.at(-1)?.at ?? 0;
  if (isNewestWaiting(newest)) return { current: newestWaitingAt(), next: null, newest: newestWaitingAt()! };
  return {
    current: reachable(past.at(-1), fromEditor)?.at ?? null,
    next: reachable(future.at(-1), fromEditor)?.undoneAt ?? null,
    newest,
  };
};

const showUndoToast = (message: string, action: string, onAction: () => void) => {
  const content = createElement(ActionToast, {
    message,
    action,
    onAction: () => {
      toast.dismiss(TOAST_ID);
      onAction();
    },
  });
  if (toast.isActive(TOAST_ID)) toast.update(TOAST_ID, { render: content, autoClose: 5000 });
  else toast(content, { toastId: TOAST_ID });
};

const showStepToast = (change: LibraryChange, wasUndo: boolean) =>
  showUndoToast(
    wasUndo
      ? i18n.t('library.navigator.undo.undone', { action: change.label })
      : i18n.t('library.navigator.undo.redone', { action: change.label }),
    wasUndo ? i18n.t('library.navigator.undo.redo') : i18n.t('library.filterExit.undo'),
    () => void (wasUndo ? redoLibraryChange(change) : undoLibraryChange(change)),
  );

export const offerLibraryUndo = (change: LibraryChange, message: string) =>
  showUndoToast(message, i18n.t('library.filterExit.undo'), () => {
    if (nextLibraryUndo() === change) void undoLibraryChange(change);
  });

const push = (toPast: boolean, recorded: RecordedChange) =>
  useLibraryHistory.setState((state) =>
    toPast ? { past: [...state.past, recorded] } : { future: [...state.future, recorded] },
  );

const step = async (isUndo: boolean, wanted?: LibraryChange) => {
  const { past, future } = useLibraryHistory.getState();
  const recorded = (isUndo ? past : future).at(-1);
  if (isStepping || (wanted && recorded?.change !== wanted)) return;
  if (!wanted && isNewestWaiting(isUndo ? recorded?.at : recorded?.undoneAt)) {
    if (isUndo) dropNewestWaiting();
    return;
  }
  if (!recorded) return;
  isStepping = true;
  const steppedAt = Date.now();
  const recordingsBefore = recordings;
  useLibraryHistory.setState(isUndo ? { past: past.slice(0, -1) } : { future: future.slice(0, -1) });
  try {
    const outcome = await (isUndo ? recorded.change.undo() : recorded.change.redo());
    if (outcome === false) push(isUndo, recorded);
    if (outcome === NOTHING_STEPPED && recorded.change.movesFiles) forgetUndoneChanges();
    if (outcome === false || outcome === NOTHING_STEPPED) return;
    if (!isUndo) push(true, recorded);
    else if (recordings === recordingsBefore) push(false, { ...recorded, undoneAt: steppedAt });
    showStepToast(recorded.change, isUndo);
  } catch (err) {
    console.error('Library undo failed:', err);
    // The steps beyond it name the files where they were before it.
    if (recorded.change.movesFiles) push(isUndo, recorded);
    toast.error(i18n.t('library.navigator.failed', { err: String(err) }));
  } finally {
    isStepping = false;
  }
};

/** Undoes the newest action, or only `wanted` if that is the newest recorded one. */
export const undoLibraryChange = (wanted?: LibraryChange) => step(true, wanted);

export const redoLibraryChange = (wanted?: LibraryChange) => step(false, wanted);
