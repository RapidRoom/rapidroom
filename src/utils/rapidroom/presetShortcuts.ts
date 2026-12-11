import type { UserPreset } from '../../hooks/usePresets';
import type { KeybindDefinition } from '../keyboardUtils';

export const favoritePresetKeybinds = Array.from({ length: 9 }, (_, index): KeybindDefinition => {
  const slot = index + 1;
  return {
    action: `apply_favorite_preset_${slot}`,
    description: `settings.keybinds.actions.apply_favorite_preset_${slot}`,
    defaultCombo: ['alt', `Digit${slot}`],
    section: 'editing',
  };
});

export const isFavoritePresetAction = (action: string) =>
  favoritePresetKeybinds.some((definition) => definition.action === action);

export function favoritePresets(catalog: UserPreset[]) {
  return catalog
    .flatMap(({ folder, preset }) => (folder ? folder.children : preset ? [preset] : []))
    .filter((preset) => preset.favorite);
}
