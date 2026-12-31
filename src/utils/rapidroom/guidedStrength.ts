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

/**
 * Guides that were just drawn or moved, and whose correction would be dropped at this Strength, start at the
 * highest that works, in the same History step. A saved edit that is only opened keeps its picture.
 */
export const startAtWorkingStrength = async (
  setAdjustments: (update: (prev: Adjustments) => Adjustments) => void,
): Promise<void> => {
  const { adjustments: step, selectedImage } = useEditorStore.getState();
  const guided = step.guidedPerspective;
  if (!selectedImage || !guided?.enabled) return;
  const max = await findMaxStrength(guided.lines, selectedImage.width, selectedImage.height);
  if (max === null || (guided.strength ?? FULL_STRENGTH) <= max) return;
  amendStep(step, () =>
    setAdjustments((prev) => ({ ...prev, guidedPerspective: { ...prev.guidedPerspective, strength: max } })),
  );
};
