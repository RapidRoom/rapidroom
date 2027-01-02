import { createElement, type ReactNode } from 'react';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import ActionToast from '../components/ui/ActionToast';
import { errorText } from './errors';
import { debouncedSetHistory } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import {
  askedAt,
  dropNewestWaiting,
  newestValueEdit,
  newestWaitingAt,
  nextTime,
  photosSince,
  placeOfMove,
  type ValueEdit,
} from './rapidroom/pendingValues';
import {
  dropWaitingSteps,
  finishStep,
  isStepRunning,
  MAX_WAIT_MS,
  sayInterrupted,
  startNewAction,
  startStep,
  waitForStep,
} from './rapidroom/waitingSteps';

export interface LibraryChange {
  label: string;
  movesFiles?: boolean;
  /** A paste of adjustments can stay in place when Undo reaches a value on other photos. */
  pastePaths?: string[];
  /** With nothing left to change, say so and let the key take the step before. */
  passesOn?: boolean;
  /** The video project in whose media list it was made. Undo there reaches only such steps of the Library. */
  project?: string;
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
  /** When photos were last deleted. Not a step: the next Ctrl+Z only says that they don't come back. */
  deletedAt: number;
}

const HISTORY_LIMIT = 100;
const TOAST_ID = 'library-undo';
let toastNumber = 0;
const LATE_TOAST_ID = 'library-undo-late';

export const useLibraryHistory = create<LibraryHistory>(() => ({ past: [], future: [], deletedAt: 0 }));
/** Returned by an undo or redo that had nothing left to change: the step is used up, without a toast. */
export const NOTHING_STEPPED = 'nothing';
let recordings = 0;

/** `at` is when the user asked for it, or its place for a rename or move (`whileUndoWaits`). */
export const recordLibraryChange = (change: LibraryChange, at = askedAt()) => {
  debouncedSetHistory.flush();
  startNewAction();
  recordings += 1;
  useLibraryHistory.setState(({ past }) => {
    // A change that took long or waited for values comes before what the user did meanwhile. Not sorted: a redone step
    // keeps its time, and can stand behind newer ones.
    const before = past.findLastIndex((step) => step.at <= at) + 1;
    return { past: past.toSpliced(before, 0, { change, at }).slice(-HISTORY_LIMIT), future: [] };
  });
};

/** Any number of deletes get one press, and the steps and what can be redone stay as they are. */
export const notePhotoDelete = (at: number) =>
  useLibraryHistory.setState(({ deletedAt }) => ({ deletedAt: Math.max(deletedAt, at) }));
const forgetPhotoDelete = () => useLibraryHistory.setState({ deletedAt: 0 });

type Recorded = Promise<LibraryChange | null>;
let unrecorded: {
  /** When the user asked for it, and its place among the steps once it runs. */
  at: number;
  change: Recorded;
  /** Newer steps that an undo pressed meanwhile will take back, and when it was pressed. */
  undoing: Map<LibraryChange, number>;
} | null = null;
/** The one that runs. Others can wait behind it. */
let running: Recorded | null = null;

/** Undos pressed while a rename or move waited for its turn: what they take back comes before it. */
const presses = new Set<object>();
const beforeNextMove = async (press: () => Promise<void>) => {
  const own = {};
  presses.add(own);
  const tooLate = setTimeout(() => presses.delete(own), MAX_WAIT_MS);
  try {
    await press();
  } finally {
    clearTimeout(tooLate);
    presses.delete(own);
  }
};

/**
 * For an action that gives photos other names: until its step is recorded, an older step would reach
 * other photos under the names it knows. An undo pressed meanwhile waits, and takes back the newest
 * action: this one, or what the user did since. `work` records its step with the place that it is given: what was
 * written while it waited for its turn is before it. `now` gives the names that photos have once the rename or move
 * before this one is over.
 */
export const whileUndoWaits = async <T>(
  work: (at: number, now: (path: string) => string) => Promise<T>,
): Promise<T> => {
  startNewAction();
  const earlier = unrecorded?.change;
  let settle = (_: LibraryChange | null) => {};
  const now = photosSince();
  const recorded: Recorded = new Promise((resolve) => (settle = resolve));
  const entry = { at: nextTime(), change: recorded, undoing: new Map() };
  unrecorded = entry;
  let change: LibraryChange | null = null;
  try {
    await earlier;
    while (isStepRunning() || presses.size > 0) await new Promise((resume) => setTimeout(resume, 50));
    running = recorded;
    const at = (entry.at = placeOfMove());
    const result = await work(at, now);
    const own = useLibraryHistory.getState().past.find((step) => step.at === at && step.change.movesFiles);
    change = own?.change ?? null;
    return result;
  } finally {
    if (unrecorded === entry) unrecorded = null;
    if (running === recorded) running = null;
    settle(change);
  }
};

export const forgetLibraryChange = (change: LibraryChange) => {
  const isOther = (recorded: RecordedChange) => recorded.change !== change;
  useLibraryHistory.setState(({ past, future }) => ({ past: past.filter(isOther), future: future.filter(isOther) }));
};

let forgettings = 0;
export const timesForgotten = () => forgettings;

export const forgetLibraryChanges = () => {
  forgettings += 1;
  dropWaitingSteps();
  useLibraryHistory.setState({ past: [], future: [], deletedAt: 0 });
};

/** After a step that moves files ended differently than before: later steps name files that are elsewhere. */
export const forgetUndoneChanges = () => useLibraryHistory.setState({ future: [] });

export const nextLibraryUndo = () => useLibraryHistory.getState().past.at(-1)?.change ?? null;

export const nextLibraryRedo = () => useLibraryHistory.getState().future.at(-1)?.change ?? null;

/** Whether the user's newest action still waits for values, so that it isn't recorded yet. */
const isNewestWaiting = (recordedAt = 0) => (newestWaitingAt() ?? -1) >= recordedAt;

/** Whether photos were deleted after everything that Ctrl+Z could take back. */
const isDeleteNewest = () => {
  const { past, deletedAt } = useLibraryHistory.getState();
  const others = [past.at(-1)?.at, newestWaitingAt(), newestValueEdit()?.at, unrecorded?.at];
  return deletedAt > Math.max(...others.map((at) => at ?? 0));
};

export const canUndoLibraryChange = () =>
  nextLibraryUndo() !== null ||
  isDeleteNewest() ||
  isNewestWaiting() ||
  isStepRunning() ||
  unrecorded !== null ||
  newestValueEdit() !== null;

export const canRedoLibraryChange = () => nextLibraryRedo() !== null || isStepRunning();

const reachable = (recorded: RecordedChange | undefined, fromEditor: boolean) =>
  recorded && !(fromEditor && recorded.change.movesFiles) ? recorded : undefined;

export const libraryTimeline = ({ past, future, deletedAt }: LibraryHistory, fromEditor = false) => {
  const isUnrecorded = unrecorded !== null && !fromEditor;
  const newest = isUnrecorded
    ? Math.max(unrecorded!.at, past.at(-1)?.at ?? 0)
    : (future[0]?.at ?? past.at(-1)?.at ?? 0);
  if (isNewestWaiting(newest)) return { current: newestWaitingAt(), next: null, newest: newestWaitingAt()! };
  if (isUnrecorded) return { current: newest, next: null, newest };
  const saving = newestValueEdit();
  if (saving && saving.at >= newest) return { current: saving.at, next: null, newest: saving.at };
  return {
    current: deletedAt > (past.at(-1)?.at ?? 0) ? deletedAt : (reachable(past.at(-1), fromEditor)?.at ?? null),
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
  const text = gone > 0 ? i18n.t('library.navigator.undo.leftOut', { message, count: gone }) : message;
  if (wasUndo && nextLibraryRedo() !== change) return showToast(text);
  showUndoToast(
    text,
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

const pushFuture = (recorded: RecordedChange) =>
  useLibraryHistory.setState(({ future }) => ({ future: [...future, recorded] }));

/** Puts a step on top of `before`, the past when it began, and below what was recorded since with a later place. */
const pushPast = (recorded: RecordedChange, place: number, before: RecordedChange[]) =>
  useLibraryHistory.setState(({ past }) => {
    const later = past.findIndex((step) => !before.includes(step) && step.at > place);
    return { past: past.toSpliced(later < 0 ? past.length : later, 0, recorded) };
  });

/** Keep the target of a press that waited for a save or a move, even if another step arrived meanwhile. */
const stepInTime = async (
  pressedAt: number,
  isUndo: boolean,
  wanted?: LibraryChange,
  edit?: ValueEdit,
): Promise<void> => {
  if (Date.now() - pressedAt >= MAX_WAIT_MS) {
    toast.info(i18n.t('library.navigator.undo.tooLate'), { toastId: LATE_TOAST_ID });
    return;
  }
  if (waitForStep(() => void stepInTime(pressedAt, isUndo, wanted, edit), isUndo)) return;
  const { past, future } = useLibraryHistory.getState();
  const hasNewer = (past.at(-1)?.at ?? 0) > pressedAt;
  if (!isUndo) {
    // As after every new action, there is nothing to redo.
    if (!hasNewer) await step(false);
    return;
  }
  // Repeated presses can already have taken back this same rename.
  if (wanted && future.some(({ change }) => change === wanted)) return;
  const saving = newestValueEdit();
  if (running) return sayInterrupted();
  // What waits for the rename that is taken back gives its values to the old names then.
  if (wanted ? saving?.names : isNewestWaiting(pressedAt) || (saving && saving.at > pressedAt)) return sayInterrupted();
  const index = past.findLastIndex(({ change, at }) => (edit ? at === edit.at : change === wanted));
  const target = past[index];
  if (!target) {
    // The edit changed nothing, went into the step before it (the keyword painter), or an earlier press took it back.
    if (wanted || hasNewer) return sayInterrupted();
    const before = past.at(-1);
    if (!before) return;
    // Out of reach there, as for a single press.
    if (before.change.movesFiles && useUIStore.getState().activeView !== 'library') return sayInterrupted();
    // Not `step`, which would find a rename that was given after the key and waits for it.
    return takeStep(true, before, past, true);
  }
  const later = past.slice(index + 1);
  // A later step can depend on the new names or values. Only cross pastes known to affect other photos.
  if (later.length > 0) {
    if (!edit?.names || target.change.movesFiles) return sayInterrupted();
    const names = new Set(edit.names);
    if (!later.every(({ change }) => change.pastePaths?.every((path) => !names.has(path)))) return sayInterrupted();
  }
  await takeStep(true, target, past, !wanted && later.length === 0);
};

/** Pressed while the newest action, keywords or texts, is still being saved: it gets its step first. */
const stepOnceSaved = (isUndo: boolean, edit: ValueEdit) =>
  beforeNextMove(async () => {
    const pressedAt = nextTime();
    // What could not be saved has its message, and the key did not mean the step before.
    const [saved] = await Promise.all([edit.saved, running]);
    if (saved === false) return;
    await stepInTime(pressedAt, isUndo, undefined, edit);
  });

const step = async (isUndo: boolean, wanted?: LibraryChange): Promise<void> => {
  if (isUndo && !wanted && isDeleteNewest()) {
    forgetPhotoDelete();
    toast.info(i18n.t('library.navigator.undo.deleted'));
    return;
  }
  // With `wanted`, a step that comes before a rename or move that still waits for its turn.
  if (unrecorded && (running || !wanted)) {
    const pressedAt = nextTime();
    const { at, change: own, undoing } = unrecorded;
    const newer = useLibraryHistory.getState().past.filter((recorded) => recorded.at > at);
    const isTaken = (change: LibraryChange) => pressedAt - (undoing.get(change) ?? -Infinity) < MAX_WAIT_MS;
    const newest = newer.filter(({ change }) => !isTaken(change)).at(-1);
    if (isUndo && !wanted && isNewestWaiting(newest?.at ?? at)) return dropNewestWaiting();
    // Given while the rename runs, and still being saved.
    const saving = newestValueEdit();
    if (isUndo && !wanted && saving && saving.at >= (newest?.at ?? at)) return stepOnceSaved(isUndo, saving);
    if (!isUndo || wanted || useUIStore.getState().activeView !== 'library') return;
    const target = newest?.change;
    if (!target) {
      const change = await own;
      if (change) await stepInTime(pressedAt, true, change);
      return;
    }
    undoing.set(target, pressedAt);
    return beforeNextMove(async () => {
      await running;
      await stepInTime(pressedAt, true, target);
    });
  }
  if (waitForStep(() => void step(isUndo, wanted), isUndo)) return;
  const { past, future } = useLibraryHistory.getState();
  const recorded = (isUndo ? past : future).at(-1);
  if (wanted && recorded?.change !== wanted) return;
  if (!wanted && isNewestWaiting(isUndo ? recorded?.at : recorded?.undoneAt)) {
    if (isUndo) dropNewestWaiting();
    return;
  }
  const saving = newestValueEdit();
  if (saving && saving.at >= (past.at(-1)?.at ?? 0)) {
    if (!wanted) return stepOnceSaved(isUndo, saving);
    // It has the names that the photos have now, and will be the newest step.
    if (isUndo && saving.names && wanted.movesFiles) return;
  }
  if (!recorded) return;
  await takeStep(isUndo, recorded, past, !wanted);
};

const takeStep = async (isUndo: boolean, recorded: RecordedChange, past: RecordedChange[], canPassOn: boolean) => {
  const index = past.indexOf(recorded);
  const hasLater = isUndo && index < past.length - 1;
  const press = startStep(() => void step(isUndo));
  let failed = false;
  let passesOn = false;
  const steppedAt = Date.now();
  const recordingsBefore = recordings;
  const place = !isUndo && recorded.change.movesFiles ? placeOfMove() : recorded.at;
  const pushBack = () => (isUndo ? pushPast(recorded, place, past.slice(0, index)) : pushFuture(recorded));
  useLibraryHistory.setState(({ future }) =>
    isUndo ? { past: past.toSpliced(index, 1) } : { future: future.slice(0, -1) },
  );
  try {
    const outcome = await (isUndo ? recorded.change.undo() : recorded.change.redo());
    failed = outcome === false;
    if (failed) pushBack();
    if (failed && hasLater) sayInterrupted();
    else if (failed && isUndo) offerSkip(recorded.change);
    if (outcome === NOTHING_STEPPED && recorded.change.passesOn) {
      passesOn = canPassOn;
      showGoneToast(recorded.change);
    }
    if (outcome === NOTHING_STEPPED && recorded.change.movesFiles) {
      forgetUndoneChanges();
      dropWaitingSteps();
    }
    if (outcome === false || outcome === NOTHING_STEPPED) return;
    if (!isUndo) {
      pushPast(recorded, place, past);
      // The step keeps its time, and is the newest again.
      forgetPhotoDelete();
    } else if (!hasLater && recordings === recordingsBefore) pushFuture({ ...recorded, undoneAt: steppedAt });
    showStepToast(recorded.change, isUndo, await recorded.change.countGone?.());
  } catch (err) {
    failed = true;
    console.error('Library undo failed:', err);
    // The steps beyond it name the files where they were before it.
    if (recorded.change.movesFiles || hasLater) {
      pushBack();
      if (isUndo && !hasLater) offerSkip(recorded.change);
    }
    toast.error(i18n.t('library.navigator.failed', { err: errorText(err) }));
  } finally {
    finishStep(failed, passesOn ? press : undefined);
  }
};

/** Undoes the newest action, or only `wanted` if that is the newest recorded one. */
export const undoLibraryChange = (wanted?: LibraryChange) => step(true, wanted);

export const redoLibraryChange = (wanted?: LibraryChange) => step(false, wanted);
