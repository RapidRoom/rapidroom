import type { Adjustments } from '../adjustments';
import { getActiveTools, setToolActive } from '../adjustments';
import { captureOpenImage, getOpenImageDefaults } from '../developDefaults';

type SetAdjustments = (updater: (prev: Adjustments) => Adjustments, label?: string) => void;

/**
 * Resets just these keys to the open photo's defaults as one labelled undo step.
 * `toolId` also switches that section's tool back on, as the section context menu does.
 */
export const resetAdjustmentKeys = async ({
  keys,
  toolId,
  setAdjustments,
  label,
}: {
  keys: readonly string[];
  toolId?: string;
  setAdjustments: SetAdjustments;
  label?: string;
}) => {
  const stillOpen = captureOpenImage();
  const defaults = (await getOpenImageDefaults()) as unknown as Record<string, unknown>;
  if (!stillOpen()) return;
  const resetValues: Record<string, unknown> = {};
  for (const key of keys) resetValues[key] = defaults[key];
  setAdjustments(
    (prev) => ({
      ...prev,
      ...resetValues,
      ...(toolId ? { activeTools: setToolActive(getActiveTools(prev), toolId, true) } : {}),
    }),
    label,
  );
};
