import i18n from 'i18next';
import { toast } from 'react-toastify';
import { debouncedSetHistory, historyTimeline, isAwaitingRecipe, useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';

// Undo and redo pressed while a library step is still being written wait here, in the order pressed.
// Only a few: a held key must not go on undoing long after it was let go.
const MAX_WAITING = 3;
// A step that takes longer, for example on a share that hangs, must not hold back undo in the editor,
// and nobody expects the presses behind it any more.
export const MAX_WAIT_MS = 10_000;

let isRunning = false;
let startedAt = 0;
/** The user did something new since the running step began. */
let isOutdated = false;
let waiting: Array<{ press: () => void; isUndo: boolean }> = [];
let pressing: (() => void) | null = null;

const isOverdue = () => Date.now() - startedAt > MAX_WAIT_MS;

export const isStepRunning = () => isRunning && !isOverdue();

/** Whether an undo or redo was pressed that waits for the running step. False once that takes too long. */
export const isPressWaiting = () => isStepRunning() && waiting.length > 0;

export const waitForStep = (press: () => void, isUndo: boolean) => {
  if (!isRunning) return false;
  if (!isOverdue() && waiting.length < MAX_WAITING) waiting.push({ press, isUndo });
  return true;
};

export const dropWaitingSteps = () => {
  waiting = [];
  isOutdated = true;
};

/** An undo that was pressed is not carried out, because something newer came in between. */
export const sayInterrupted = () => {
  toast.info(i18n.t('library.navigator.undo.interrupted'));
};

/** An undo pressed before a new action must not take that one back. */
export const startNewAction = () => {
  if (waiting.some(({ isUndo }) => isUndo)) sayInterrupted();
  dropWaitingSteps();
};

/** Returns the key press that led to the step, to carry it out again if the step turns out to be empty. */
export const startStep = (otherwise: () => void) => {
  isRunning = true;
  isOutdated = false;
  startedAt = Date.now();
  return pressing ?? otherwise;
};

export const finishStep = (failed: boolean, again?: () => void) => {
  isRunning = false;
  if (failed || isOverdue()) dropWaitingSteps();
  else if (again && !isOutdated) waiting.unshift({ press: again, isUndo: true });
  while (!isRunning && waiting.length > 0) waiting.shift()!.press();
};

const STARTED_AT = Date.now();

/** In the Library, Ctrl+Z leaves alone what an earlier session did to the photo. */
export const sinceStart = <T extends { current: number | null; next: number | null }>(edits: T): T => ({
  ...edits,
  current: (edits.current ?? 0) >= STARTED_AT ? edits.current : null,
  next: (edits.next ?? 0) >= STARTED_AT ? edits.next : null,
});

/** An editor undo or redo, which picks its step when its turn comes. */
export function inPressOrder(press: () => void, isUndo: boolean) {
  return () => {
    const pressedAt = Date.now();
    const path = useEditorStore.getState().selectedImage?.path;
    const { activeView } = useUIStore.getState();
    const carryOut = () => {
      pressing = pressLater;
      try {
        press();
      } finally {
        pressing = null;
      }
    };
    const pressLater = () => {
      debouncedSetHistory.flush();
      const editor = useEditorStore.getState();
      // Not on another photo or in the other view, and not over an edit made after the key.
      if (
        editor.selectedImage?.path === path &&
        !isAwaitingRecipe(editor) &&
        useUIStore.getState().activeView === activeView &&
        historyTimeline(editor).newest <= pressedAt
      )
        carryOut();
    };
    if (isStepRunning()) waitForStep(pressLater, isUndo);
    else carryOut();
  };
}
