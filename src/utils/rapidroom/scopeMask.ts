// Scopes weighed by the selected mask. Adapted from Greycard's note 189
// (from jessolmstead/greycard@01621b2525158c01f7532fd1616eff55aee6cd41, GPL-3.0-or-later).
import { Panel } from '../../types/ui';

interface ScopeMaskState {
  scopesFollowMask: boolean;
  activeMaskContainerId: string | null;
  adjustments: { masks?: Array<{ id?: string; visible?: boolean; subMasks?: unknown[] }> };
}

/**
 * The mask the scopes can be weighed by: the one selected in the Masks panel, if it still exists.
 * A hidden mask or one without sub-masks has no bitmap, so the scopes would show the whole frame.
 */
export function selectedScopeMask(state: ScopeMaskState, activePanel: Panel | null): string | null {
  const id = state.activeMaskContainerId;
  if (activePanel !== Panel.Masks || !id) return null;
  const mask = state.adjustments.masks?.find((candidate) => candidate.id === id);
  return mask && mask.visible !== false && mask.subMasks?.length !== 0 ? id : null;
}

/** The mask id to send with a preview request, or null for the whole frame. */
export function scopeMaskFor(state: ScopeMaskState, activePanel: Panel | null): string | null {
  return state.scopesFollowMask ? selectedScopeMask(state, activePanel) : null;
}
