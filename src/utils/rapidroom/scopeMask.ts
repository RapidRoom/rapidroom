// Scopes weighed by the selected mask. Adapted from Greycard's note 189
// (from jessolmstead/greycard@01621b2525158c01f7532fd1616eff55aee6cd41, GPL-3.0-or-later).
import { Panel } from '../../types/ui';

interface ScopeMaskState {
  scopesFollowMask: boolean;
  activeMaskContainerId: string | null;
  adjustments: { masks?: Array<{ id?: string }> };
}

/** The mask the scopes can be weighed by: the one selected in the Masks panel, if it still exists. */
export function selectedScopeMask(state: ScopeMaskState, activePanel: Panel | null): string | null {
  const id = state.activeMaskContainerId;
  if (activePanel !== Panel.Masks || !id) return null;
  return state.adjustments.masks?.some((mask) => mask.id === id) ? id : null;
}

/** The mask id to send with a preview request, or null for the whole frame. */
export function scopeMaskFor(state: ScopeMaskState, activePanel: Panel | null): string | null {
  return state.scopesFollowMask ? selectedScopeMask(state, activePanel) : null;
}
