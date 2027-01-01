import { useEditorStore } from '../../store/useEditorStore';
import type { Adjustments } from '../adjustments';
import { ADJUSTMENT_SECTIONS, getActiveTools, setToolActive } from '../adjustments';
import { rememberStyleSnapshot, styleSnapshot } from '../appliedPreset';
import { captureOpenImage, getOpenImageDefaults } from '../developDefaults';
import { withAnchors } from '../maskUtils';
import { dropOverwrittenStyles } from '../styleStack';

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

/**
 * Resets all sections of the Adjustments panel. Masks and framing stay, and so does a Style that brought
 * some of them; a Style that only set values of the panel goes.
 */
export const resetPanelAdjustments = async (setAdjustments: SetAdjustments, label: string) => {
  const stillOpen = captureOpenImage();
  const defaults = await getOpenImageDefaults();
  if (!stillOpen()) return;
  const { adjustments, selectedImage } = useEditorStore.getState();
  const values = Object.fromEntries(
    Object.values(ADJUSTMENT_SECTIONS)
      .flat()
      .map((key) => [key, defaults[key as keyof Adjustments]]),
  );
  const next = withAnchors({
    ...adjustments,
    ...values,
    // A raw starts again with today's way to fit strong colours, as with every other Reset (#1172).
    ...(defaults.colorFitVersion && { colorFitVersion: defaults.colorFitVersion }),
    activeTools: { ...defaults.activeTools },
  } as Adjustments);
  const stack = selectedImage && styleSnapshot(selectedImage.path, adjustments);
  // The panel has no control for `lutData`, but a preset with a LUT has the key.
  if (stack)
    rememberStyleSnapshot(selectedImage.path, next, dropOverwrittenStyles(stack, { lutData: null, ...values }, next));
  setAdjustments(() => next, label);
};
