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

export interface PendingStroke extends ObjectStroke {
  taskId: string;
  subMaskId: string;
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

export const addPendingStroke = (subMaskId: string, stroke: ObjectStroke): string => {
  const taskId = `object-stroke-${++count}`;
  useObjectStrokes.setState(({ pending }) => ({ pending: [...pending, { ...stroke, taskId, subMaskId }] }));
  return taskId;
};

export const isPendingStroke = (taskId: string) =>
  useObjectStrokes.getState().pending.some((stroke) => stroke.taskId === taskId);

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
export const dropPendingStrokes = (subMaskId?: string) =>
  cancel(useObjectStrokes.getState().pending.filter((stroke) => !subMaskId || stroke.subMaskId === subMaskId));

/** Undo takes back the stroke that was painted last, even before the mask has changed. */
export const undoPendingStroke = () => {
  const last = useObjectStrokes.getState().pending.at(-1);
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
