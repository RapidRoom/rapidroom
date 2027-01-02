import { createElement, type ReactNode } from 'react';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import ActionToast from '../components/ui/ActionToast';
import { errorText } from './errors';
import { debouncedSetHistory } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { askedAt, dropNewestWaiting, newestValueEdit, newestWaitingAt, photosSince } from './rapidroom/pendingValues';
import {
  dropWaitingSteps,
  finishStep,
  isStepRunning,
  MAX_WAIT_MS,
  startStep,
  waitForStep,
} from './rapidroom/waitingSteps';

export interface LibraryChange {
  label: string;
  movesFiles?: boolean;
  /** With nothing left to change, say so and let the key take the step before. */
  passesOn?: boolean;
  /** How many of its photos were deleted since. They are left out. */
  countGone?(): Promise<number>;
  /** Whether it is known that no other file has an old name of a photo that a refused undo left in place. */
  leavesNamesFree?(): boolean;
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
let toastNumber = 0;
const LATE_TOAST_ID = 'library-undo-late';

export const useLibraryHistory = create<LibraryHistory>(() => ({ past: [], future: [] }));
/** Returned by an undo or redo that had nothing left to change: the step is used up, without a toast. */
export const NOTHING_STEPPED = 'nothing';
let recordings = 0;

/** `at` is when the user asked for it. */
export const recordLibraryChange = (change: LibraryChange, at = askedAt()) => {
  debouncedSetHistory.flush();
  dropWaitingSteps();
  recordings += 1;
  useLibraryHistory.setState(({ past }) => ({
    // A change that took long or waited for values comes before what the user did meanwhile.
    past: [...past, { change, at }].sort((a, b) => a.at - b.at).slice(-HISTORY_LIMIT),
    future: [],
  }));
};

let unrecorded: {
  at: number;
  change: Promise<LibraryChange | null>;
  /** Newer steps that an undo pressed meanwhile will take back, and when it was pressed. */
  undoing: Map<LibraryChange, number>;
} | null = null;

/**
 * For an action that gives photos other names: until its step is recorded, an older step would reach
 * other photos under the names it knows. An undo pressed meanwhile waits, and takes back the newest
 * action: this one, or what the user did since. `work` records its step with the time that it is given,
 * and `now` gives the names that photos have once the rename or move before this one is over.
 */
export const whileUndoWaits = async <T>(
  work: (at: number, now: (path: string) => string) => Promise<T>,
): Promise<T> => {
  dropWaitingSteps();
  const earlier = unrecorded?.change;
  let settle = (_: LibraryChange | null) => {};
  const at = Date.now();
  const now = photosSince();
  const entry = { at, change: new Promise<LibraryChange | null>((resolve) => (settle = resolve)), undoing: new Map() };
  unrecorded = entry;
  let change: LibraryChange | null = null;
  try {
    await earlier;
    while (isStepRunning()) await new Promise((resume) => setTimeout(resume, 50));
    const result = await work(at, now);
    const own = useLibraryHistory.getState().past.find((step) => step.at === at && step.change.movesFiles);
    change = own?.change ?? null;
    return result;
  } finally {
    if (unrecorded === entry) unrecorded = null;
    settle(change);
  }
};

export const forgetLibraryChange = (change: LibraryChange) =>
  useLibraryHistory.setState(({ past }) => ({ past: past.filter((recorded) => recorded.change !== change) }));

let forgettings = 0;
export const timesForgotten = () => forgettings;

export const forgetLibraryChanges = () => {
  forgettings += 1;
  dropWaitingSteps();
  useLibraryHistory.setState({ past: [], future: [] });
};

/** After a step that moves files ended differently than before: later steps name files that are elsewhere. */
export const forgetUndoneChanges = () => useLibraryHistory.setState({ future: [] });

export const nextLibraryUndo = () => useLibraryHistory.getState().past.at(-1)?.change ?? null;

export const nextLibraryRedo = () => useLibraryHistory.getState().future.at(-1)?.change ?? null;

/** Whether the user's newest action still waits for values, so that it isn't recorded yet. */
const isNewestWaiting = (recordedAt = 0, until?: number) => (newestWaitingAt(until) ?? -1) >= recordedAt;

export const canUndoLibraryChange = () =>
  nextLibraryUndo() !== null ||
  isNewestWaiting() ||
  isStepRunning() ||
  unrecorded !== null ||
  newestValueEdit() !== null;

export const canRedoLibraryChange = () => nextLibraryRedo() !== null || isStepRunning();

const reachable = (recorded: RecordedChange | undefined, fromEditor: boolean) =>
  recorded && !(fromEditor && recorded.change.movesFiles) ? recorded : undefined;

export const libraryTimeline = ({ past, future }: LibraryHistory, fromEditor = false) => {
  const isUnrecorded = unrecorded !== null && !fromEditor;
  const newest = isUnrecorded
    ? Math.max(unrecorded!.at, past.at(-1)?.at ?? 0)
    : (future[0]?.at ?? past.at(-1)?.at ?? 0);
  if (isNewestWaiting(newest)) return { current: newestWaitingAt(), next: null, newest: newestWaitingAt()! };
  if (isUnrecorded) return { current: newest, next: null, newest };
  const saving = newestValueEdit();
  if (saving && saving.at >= newest) return { current: saving.at, next: null, newest: saving.at };
  return {
    current: reachable(past.at(-1), fromEditor)?.at ?? null,
    next: reachable(future.at(-1), fromEditor)?.undoneAt ?? null,
    newest,
  };
};

const toastId = () => `${TOAST_ID}-${toastNumber}`;

/** One message at a time. Each gets its own id: while one slides out, a new one with the same id is dropped. */
const showToast = (content: ReactNode) => {
  if (toast.isActive(toastId())) {
    toast.update(toastId(), { render: content, autoClose: 5000 });
    return;
  }
  toastNumber += 1;
  toast(content, { toastId: toastId() });
};

const showUndoToast = (message: string, action: string, onAction: () => void) => {
  const content = createElement(ActionToast, {
    message,
    action,
    onAction: () => {
      toast.dismiss(toastId());
      onAction();
    },
  });
  showToast(content);
};

const showStepToast = (change: LibraryChange, wasUndo: boolean, gone = 0) => {
  const message = wasUndo
    ? i18n.t('library.navigator.undo.undone', { action: change.label })
    : i18n.t('library.navigator.undo.redone', { action: change.label });
  showUndoToast(
    gone > 0 ? i18n.t('library.navigator.undo.leftOut', { message, count: gone }) : message,
    wasUndo ? i18n.t('library.navigator.undo.redo') : i18n.t('library.filterExit.undo'),
    () => void (wasUndo ? redoLibraryChange(change) : undoLibraryChange(change)),
  );
};

export const showGoneToast = (change: Pick<LibraryChange, 'label'>) => {
  showToast(i18n.t('library.navigator.undo.photosGone', { action: change.label }));
};

export const offerLibraryUndo = (change: LibraryChange, message: string) =>
  showUndoToast(message, i18n.t('library.filterExit.undo'), () => {
    if (nextLibraryUndo() === change) void undoLibraryChange(change);
  });

/**
 * An undo that was refused stays the next one, because it can work later. This lets the user go on
 * without it. Older steps know the photos by their old names: if other files have those now, they go too.
 */
const offerSkip = (change: LibraryChange) => {
  const isAlone = !change.movesFiles || !!change.leavesNamesFree?.();
  showUndoToast(
    i18n.t('library.navigator.undo.stuck', { action: change.label }),
    i18n.t(isAlone ? 'library.navigator.undo.skip' : 'library.navigator.undo.forget'),
    () => {
      if (nextLibraryUndo() !== change) return;
      if (isAlone) forgetLibraryChange(change);
      else forgetLibraryChanges();
    },
  );
};

const push = (toPast: boolean, recorded: RecordedChange) =>
  useLibraryHistory.setState((state) =>
    toPast ? { past: [...state.past, recorded] } : { future: [...state.future, recorded] },
  );

/** Pressed while the newest action, keywords or texts, is still being saved: it gets its step first. */
const stepOnceSaved = async (isUndo: boolean, saved: Promise<unknown>) => {
  const pressedAt = Date.now();
  // What could not be saved has its message, and the key did not mean the step before.
  if ((await saved) === false || (useLibraryHistory.getState().past.at(-1)?.at ?? 0) > pressedAt) return;
  if (Date.now() - pressedAt < MAX_WAIT_MS) await step(isUndo, undefined, pressedAt);
  else toast.info(i18n.t('library.navigator.undo.tooLate'), { toastId: LATE_TOAST_ID });
};

/** The key did not mean what the user did after `pressedAt`. */
const step = async (isUndo: boolean, wanted?: LibraryChange, pressedAt = Date.now()): Promise<void> => {
  if (unrecorded) {
    const { at, change: own, undoing } = unrecorded;
    const newer = useLibraryHistory.getState().past.filter((recorded) => recorded.at > at);
    const isTaken = (change: LibraryChange) => pressedAt - (undoing.get(change) ?? -Infinity) < MAX_WAIT_MS;
    const newest = newer.filter(({ change }) => !isTaken(change)).at(-1);
    if (isUndo && !wanted && isNewestWaiting(newest?.at ?? at, pressedAt)) return dropNewestWaiting(pressedAt);
    // Given while the rename runs, and still being saved.
    const saving = newestValueEdit(pressedAt);
    if (isUndo && !wanted && saving && saving.at >= (newest?.at ?? at)) return stepOnceSaved(isUndo, saving.saved!);
    if (!isUndo || wanted || useUIStore.getState().activeView !== 'library') return;
    const target = newest?.change;
    if (target) undoing.set(target, pressedAt);
    const recorded = await own;
    const change = target ?? recorded;
    if (!change) return;
    if (Date.now() - pressedAt < MAX_WAIT_MS) await step(true, change);
    else toast.info(i18n.t('library.navigator.undo.tooLate'), { toastId: LATE_TOAST_ID });
    return;
  }
  if (waitForStep(() => void step(isUndo, wanted))) return;
  const { past, future } = useLibraryHistory.getState();
  const recorded = (isUndo ? past : future).at(-1);
  if (wanted && recorded?.change !== wanted) return;
  if (!wanted && isNewestWaiting(isUndo ? recorded?.at : recorded?.undoneAt, pressedAt)) {
    if (isUndo) dropNewestWaiting(pressedAt);
    return;
  }
  const saving = newestValueEdit(pressedAt);
  if (!wanted && saving && saving.at >= (past.at(-1)?.at ?? 0)) return stepOnceSaved(isUndo, saving.saved!);
  if (!recorded) return;
  const press = startStep(() => void step(isUndo));
  let failed = false;
  let passesOn = false;
  const steppedAt = Date.now();
  const recordingsBefore = recordings;
  useLibraryHistory.setState(isUndo ? { past: past.slice(0, -1) } : { future: future.slice(0, -1) });
  try {
    const outcome = await (isUndo ? recorded.change.undo() : recorded.change.redo());
    failed = outcome === false;
    if (failed) push(isUndo, recorded);
    if (failed && isUndo) offerSkip(recorded.change);
    if (outcome === NOTHING_STEPPED && recorded.change.passesOn) {
      passesOn = !wanted;
      showGoneToast(recorded.change);
    }
    if (outcome === NOTHING_STEPPED && recorded.change.movesFiles) {
      forgetUndoneChanges();
      dropWaitingSteps();
    }
    if (outcome === false || outcome === NOTHING_STEPPED) return;
    if (!isUndo) push(true, recorded);
    else if (recordings === recordingsBefore) push(false, { ...recorded, undoneAt: steppedAt });
    showStepToast(recorded.change, isUndo, await recorded.change.countGone?.());
  } catch (err) {
    failed = true;
    console.error('Library undo failed:', err);
    // The steps beyond it name the files where they were before it.
    if (recorded.change.movesFiles) {
      push(isUndo, recorded);
      if (isUndo) offerSkip(recorded.change);
    }
    toast.error(i18n.t('library.navigator.failed', { err: errorText(err) }));
  } finally {
    finishStep(failed, passesOn ? press : undefined);
  }
};

/** Undoes the newest action, or only `wanted` if that is the newest recorded one. */
export const undoLibraryChange = (wanted?: LibraryChange) => step(true, wanted);

export const redoLibraryChange = (wanted?: LibraryChange) => step(false, wanted);
