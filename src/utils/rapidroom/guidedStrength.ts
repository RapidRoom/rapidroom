import { invoke } from '@tauri-apps/api/core';
import { useEditorStore } from '../../store/useEditorStore';
import type { Adjustments } from '../adjustments';
import { amendStep } from './replaceStep';

type Guided = NonNullable<Adjustments['guidedPerspective']>;

export const FULL_STRENGTH = 100;

/** The highest Perspective Strength that these guides allow; null: none at all. */
export const findMaxStrength = (lines: Guided['lines'], width: number, height: number) =>
  invoke<{ maxStrength: number | null }>('calculate_guided_perspective', { lines, width, height }).then(
    ({ maxStrength }) => maxStrength,
  );

/** The Strength that the app lowered by itself, and the one from before; until the photo is opened again. */
let lowered: { path: string; opening?: number; to: number; from: number } | null = null;

/** The person moved the slider: from now on the value is theirs. */
export const keepChosenStrength = () => void (lowered = null);

/**
 * Guides that were just drawn or moved, and whose correction would be dropped at this Strength, start at the
 * highest that works, in the same History step. A later move raises that value again, never a chosen one.
 * A saved edit that is only opened keeps its picture.
 */
export const startAtWorkingStrength = async (
  setAdjustments: (update: (prev: Adjustments) => Adjustments) => void,
): Promise<void> => {
  const { adjustments: step, selectedImage } = useEditorStore.getState();
  const guided = step.guidedPerspective;
  if (!selectedImage || !guided?.enabled) return;
  const { path, loadGeneration: opening, width, height } = selectedImage;
  const max = await findMaxStrength(guided.lines, width, height);
  if (max === null) return;
  const now = guided.strength ?? FULL_STRENGTH;
  const isLowered = lowered?.path === path && lowered.opening === opening && lowered.to === now;
  const from = isLowered ? lowered!.from : now;
  const to = Math.min(from, max);
  if (to === now) return;
  const strength = to === FULL_STRENGTH ? undefined : to;
  const isDone = amendStep(step, () =>
    setAdjustments((prev) => ({ ...prev, guidedPerspective: { ...prev.guidedPerspective, strength } })),
  );
  if (isDone) lowered = { path, opening, to, from };
};
