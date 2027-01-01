import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';
import { ToolType } from '../../types/masks';
import type { Coord } from '../adjustments';

/** What a drag on the photo does while an object mask is selected. */
export type ObjectTool = 'select' | 'add' | 'subtract';

export interface ObjectStroke {
  brushSize: number;
  points: Array<Coord>;
  tool: ToolType;
}

/** The path goes along with a rename and is null once the photo was deleted. */
type StrokePhoto = { readonly path: string | null };

export interface PendingStroke extends ObjectStroke {
  taskId: string;
  subMaskId: string;
  /** Virtual copies and photos that got the mask by a paste have it under the same id. */
  photo: StrokePhoto;
  /** The History step it was painted on. An edit made since then is the newer one for Undo. */
  step: unknown;
}

interface ObjectStrokesState {
  tool: ObjectTool;
  /** Painted, but not in the mask yet. The oldest one is with the model. */
  pending: Array<PendingStroke>;
}

export const useObjectStrokes = create<ObjectStrokesState>(() => ({ tool: 'select', pending: [] }));

/**
 * The stroke that a drag paints, or null when it selects an object. Alt flips Add and Subtract as it
 * does for a brush; with Select, Shift adds and Alt subtracts without changing the tool.
 */
export const strokeToolFor = (
  tool: ObjectTool,
  { hasMask, isAlt, isShift }: { hasMask: boolean; isAlt: boolean; isShift: boolean },
): ToolType | null => {
  // Nothing to correct yet: painting selects what is under the brush.
  if (!hasMask) return tool === 'select' ? null : ToolType.Brush;
  if (tool === 'select') return isShift ? ToolType.Brush : isAlt ? ToolType.Eraser : null;
  return (tool === 'add') === isAlt ? ToolType.Eraser : ToolType.Brush;
};

let count = 0;

export const addPendingStroke = (
  subMaskId: string,
  stroke: ObjectStroke,
  photo: StrokePhoto,
  step: unknown,
): string => {
  const taskId = `object-stroke-${++count}`;
  useObjectStrokes.setState(({ pending }) => ({
    pending: [...pending, { ...stroke, taskId, subMaskId, photo, step }],
  }));
  return taskId;
};

export const isPendingStroke = (taskId: string) =>
  useObjectStrokes.getState().pending.some((stroke) => stroke.taskId === taskId);

export const isStrokeOf = ({ photo, ...stroke }: PendingStroke, path: string | null | undefined, subMaskId: string) =>
  stroke.subMaskId === subMaskId && photo.path === path;

export const isStrokeWaiting = (path: string | null, subMaskId: string) =>
  useObjectStrokes.getState().pending.some((stroke) => isStrokeOf(stroke, path, subMaskId));

export const removePendingStroke = (taskId: string) =>
  useObjectStrokes.setState((state) =>
    state.pending.some((stroke) => stroke.taskId === taskId)
      ? { pending: state.pending.filter((stroke) => stroke.taskId !== taskId) }
      : state,
  );

const cancel = (strokes: Array<PendingStroke>) => {
  for (const { taskId } of strokes) {
    removePendingStroke(taskId);
    invoke(Invokes.CancelAiTask, { taskId }).catch(() => {});
  }
};

/** A new selection replaces the mask that these strokes were meant to correct. */
export const dropPendingStrokes = (path: string, subMaskId: string) =>
  cancel(useObjectStrokes.getState().pending.filter((stroke) => isStrokeOf(stroke, path, subMaskId)));

const setSteps = (isMoved: (stroke: PendingStroke) => boolean, step: unknown) => {
  if (!useObjectStrokes.getState().pending.some(isMoved)) return;
  useObjectStrokes.setState(({ pending }) => ({
    pending: pending.map((stroke) => (isMoved(stroke) ? { ...stroke, step } : stroke)),
  }));
};

/** Another object takes the place of this step in the History. */
export const keepStrokesOfStep = (from: unknown, to: unknown) => setSteps((stroke) => stroke.step === from, to);

/**
 * A result made a new step. The strokes that were painted on the one before it are still the newest, and
 * those that wait for this result come after it in any case.
 */
export const movePendingStrokes = (from: unknown, to: unknown, path: string | null, subMaskId: string) => {
  if (from !== to) setSteps((stroke) => stroke.step === from || isStrokeOf(stroke, path, subMaskId), to);
};

/** The History of a photo was loaded anew: a stroke whose step is not in it was painted on what is shown now. */
export const adoptPendingStrokes = (path: string | null, history: Array<unknown>, shown: unknown) => {
  if (path) setSteps(({ photo, step }) => photo.path === path && !history.includes(step), shown);
};

/** Undo takes back the stroke that was painted last, even before the mask has changed. */
export const undoPendingStroke = (step: unknown) => {
  const last = useObjectStrokes.getState().pending.findLast((stroke) => stroke.step === step);
  if (last) cancel([last]);
  return !!last;
};

let work: Promise<unknown> = Promise.resolve();

/** Each stroke corrects what the one before it, or the selection, has made. */
export const afterObjectWork = <T>(run: () => Promise<T>): Promise<T> => {
  const result = work.then(run);
  work = result.catch(() => {});
  return result;
};

export const duringObjectWork = <T>(running: Promise<T>): Promise<T> => {
  work = Promise.all([work, running]).catch(() => {});
  return running;
};
