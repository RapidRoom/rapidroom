import { debouncedSetHistory, historyTimeline, useEditorStore } from '../../store/useEditorStore';

// Undo and redo pressed while a library step is still being written wait here, in the order pressed.
// Only a few: a held key must not go on undoing long after it was let go.
const MAX_WAITING = 3;

let isRunning = false;
let waiting: Array<() => void> = [];
let pressing: (() => void) | null = null;

export const isStepRunning = () => isRunning;

export const waitForStep = (press: () => void) => {
  if (!isRunning) return false;
  if (waiting.length < MAX_WAITING) waiting.push(press);
  return true;
};

export const dropWaitingSteps = () => {
  waiting = [];
};

/** Returns the key press that led to the step, to carry it out again if the step turns out to be empty. */
export const startStep = (otherwise: () => void) => {
  isRunning = true;
  return pressing ?? otherwise;
};

export const finishStep = (failed: boolean, again?: () => void) => {
  isRunning = false;
  if (failed) dropWaitingSteps();
  else if (again) waiting.unshift(again);
  while (!isRunning && waiting.length > 0) waiting.shift()!();
};

const STARTED_AT = Date.now();

/** In the Library, Ctrl+Z leaves alone what an earlier session did to the photo. */
export const sinceStart = <T extends { current: number | null; next: number | null }>(edits: T): T => ({
  ...edits,
  current: (edits.current ?? 0) >= STARTED_AT ? edits.current : null,
  next: (edits.next ?? 0) >= STARTED_AT ? edits.next : null,
});

/** An editor undo or redo, which picks its step when its turn comes. */
export function inPressOrder(press: () => void) {
  return () => {
    const pressedAt = Date.now();
    const path = useEditorStore.getState().selectedImage?.path;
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
      // Not on another photo, and not over an edit made after the key.
      if (editor.selectedImage?.path === path && historyTimeline(editor).newest <= pressedAt) carryOut();
    };
    if (!waitForStep(pressLater)) carryOut();
  };
}
