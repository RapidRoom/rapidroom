/**
 * The "Classic" workspace preset: one preset that selects the Classic look, the
 * Classic panel layout and, separately switchable, the Classic keymap.
 *
 * Stored ids: `rapidroom` (default), `classic` and `classic-dark`. Settings written
 * before the rename hold `lightroom`, which means `classic`.
 */
export type WorkspacePreset = 'rapidroom' | 'classic' | 'classic-dark';
export type ClassicVariant = 'classic' | 'classic-dark';

export const WORKSPACE_PRESETS: readonly WorkspacePreset[] = ['rapidroom', 'classic', 'classic-dark'];

/** Maps any stored value, including the pre-rename `lightroom`, to a current preset id. */
export function normalizeWorkspacePreset(value: unknown): WorkspacePreset {
  if (value === 'lightroom') return 'classic';
  return value === 'classic' || value === 'classic-dark' ? value : 'rapidroom';
}

export function classicVariantOf(value: unknown): ClassicVariant | null {
  const preset = normalizeWorkspacePreset(value);
  return preset === 'rapidroom' ? null : preset;
}

export function isClassicPreset(value: unknown): boolean {
  return classicVariantOf(value) !== null;
}
