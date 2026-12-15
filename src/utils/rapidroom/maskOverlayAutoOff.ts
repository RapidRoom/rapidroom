// The mask overlay hides itself for an edit, after Greycard's Masks tab (docs/guide/masks.md
// "Naming, Show mask…", greycard-ui panel/mask.rs `look_edited` at 787755d9a8).
import { INITIAL_MASK_ADJUSTMENTS, type MaskAdjustments } from '../adjustments';

const isEmpty = (value: unknown) =>
  value === undefined ||
  value === null ||
  value === 0 ||
  value === false ||
  value === '' ||
  (Array.isArray(value) && value.length === 0) ||
  (typeof value === 'object' && value !== null && Object.keys(value).length === 0);

const deepEqual = (a: unknown, b: unknown): boolean => {
  if (a === b) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const ka = Object.keys(a as object);
  const kb = Object.keys(b as object);
  if (ka.length !== kb.length) return false;
  return ka.every((k) => deepEqual((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
};

// Whether a mask's own adjustments do nothing yet. Section switches (activeTools) alone are no
// edit; a key the defaults do not name counts as unedited while it is empty.
export function isMaskLookDefault(adjustments: MaskAdjustments | undefined): boolean {
  if (!adjustments) return true;
  const defaults = INITIAL_MASK_ADJUSTMENTS as Record<string, unknown>;
  return Object.keys({ ...defaults, ...adjustments }).every((key) => {
    if (key === 'activeTools' || key === 'id') return true;
    const value = adjustments[key];
    if (!(key in defaults)) return isEmpty(value);
    return value === undefined || deepEqual(value, defaults[key]);
  });
}

export interface MaskLookSeen {
  id: string;
  look: string;
  opacity: number;
}

// Greycard's rule (masks.md "Naming, Show mask…"; mask.rs `look_edited`, `shape_landed`):
// a change to the chosen mask's own sliders hides the overlay while the mask has an edit and
// shows it again once they are all reset; Opacity hides it only when there is an edit to see;
// a mask newly chosen or made with no edit yet shows it. Shape controls are not looked at.
// Returns whether the overlay should now be hidden, or null to leave it as it is.
export function overlayHiddenAfter(before: MaskLookSeen | null, now: MaskLookSeen, edited: boolean): boolean | null {
  if (!before || before.id !== now.id) return edited ? null : false;
  if (before.look !== now.look) return edited;
  if (before.opacity !== now.opacity && edited) return true;
  return null;
}
