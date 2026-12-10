/**
 * The "Classic" workspace preset: one preset that selects the Classic look, the
 * Classic panel layout and, separately switchable, the Classic keymap.
 *
 * Stored ids: `rapidroom` (default) and `classic`. Settings written before the
 * rename hold `lightroom` (#197). Settings written while Classic dark was its own
 * preset hold `classic-dark` (#820). Both read as `classic`.
 */
export type WorkspacePreset = 'rapidroom' | 'classic';
export type ClassicVariant = 'classic';

export const WORKSPACE_PRESETS: readonly WorkspacePreset[] = ['rapidroom', 'classic'];

/** Maps any stored value, including `lightroom` and `classic-dark`, to a current preset id. */
export function normalizeWorkspacePreset(value: unknown): WorkspacePreset {
  if (value === 'classic' || value === 'classic-dark' || value === 'lightroom') return 'classic';
  return 'rapidroom';
}

export function classicVariantOf(value: unknown): ClassicVariant | null {
  return normalizeWorkspacePreset(value) === 'classic' ? 'classic' : null;
}

export function isClassicPreset(value: unknown): boolean {
  return classicVariantOf(value) !== null;
}
