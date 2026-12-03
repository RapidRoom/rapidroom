import { useEditorStore } from '../store/useEditorStore';
import type { AiPatch, MaskContainer } from './adjustments';
import type { SubMask } from '../types/masks';

/** The depth range and feather the depth command echoes back from the request. */
export const DEPTH_SETTINGS = ['minDepth', 'maxDepth', 'minFade', 'maxFade', 'feather'] as const;

/**
 * Puts a finished AI mask result into the sub-mask, using the sub-mask as it is now (grow, feather
 * or depth range may have changed while the model ran). Does nothing, and returns false, when the
 * user has moved to another photo or the sub-mask is gone, so a result never lands on the wrong photo.
 * `keepLatest` names settings the result only echoes: the sub-mask's current value is kept.
 */

export function mergeAiMaskResult(
  subMaskId: string,
  requestedPath: string,
  newParameters: Record<string, unknown>,
  updateSubMask: (subMaskId: string, updatedData: Partial<SubMask>) => void,
  accepts: (current: SubMask) => boolean = () => true,
  keepLatest: readonly string[] = [],
): boolean {
  const { selectedImage, adjustments, patchesSentToBackend } = useEditorStore.getState();
  if (selectedImage?.path !== requestedPath) return false;
  const subMask =
    adjustments.masks?.flatMap((m: MaskContainer) => m.subMasks).find((sm: SubMask) => sm.id === subMaskId) ||
    adjustments.aiPatches?.flatMap((p: AiPatch) => p.subMasks).find((sm: SubMask) => sm.id === subMaskId);
  if (!subMask || !accepts(subMask)) return false;
  patchesSentToBackend.delete(subMaskId);
  const merged = { ...subMask.parameters, ...newParameters };
  // Some results echo the request's settings back; a value the user set since then wins.
  for (const key of keepLatest) {
    if (subMask.parameters?.[key] !== undefined) merged[key] = subMask.parameters[key];
  }
  updateSubMask(subMaskId, { parameters: merged });
  return true;
}
