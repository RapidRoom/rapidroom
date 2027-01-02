import { KEYBIND_DEFINITIONS, type KeybindDefinition } from './keyboardUtils';
import { guardOfflineAppAction } from './offlinePolicy';

export const APP_ACTION_DEFINITIONS: KeybindDefinition[] = [
  ...KEYBIND_DEFINITIONS,
  {
    action: 'reset_adjustments',
    description: 'commandPalette.resetCurrentPhoto',
    defaultCombo: [],
    section: 'editing',
  },
  { action: 'auto_adjustments', description: 'commandPalette.autoAdjustments', defaultCombo: [], section: 'editing' },
  { action: 'match_look', description: 'matchLook.menu', defaultCombo: [], section: 'editing' },
  {
    action: 'white_balance_picker',
    description: 'adjustments.color.wbPickerTooltip',
    defaultCombo: [],
    section: 'editing',
  },
  {
    action: 'color_mixer_picker',
    description: 'adjustments.color.mixerPickerTooltip',
    defaultCombo: [],
    section: 'editing',
  },
  { action: 'point_color_picker', description: 'pointColor.pick', defaultCombo: [], section: 'editing' },
  { action: 'remove_point_color', description: 'pointColor.delete', defaultCombo: [], section: 'editing' },
  { action: 'copy_location', description: 'photoLocation.copy', defaultCombo: [], section: 'library' },
  { action: 'paste_location', description: 'photoLocation.paste', defaultCombo: [], section: 'library' },
  { action: 'set_location_from', description: 'photoLocation.from.title', defaultCombo: [], section: 'library' },
  { action: 'remove_location', description: 'photoLocation.remove', defaultCombo: [], section: 'library' },
];

// Shortcuts and command-palette entries use the same guarded application handlers.
export interface AppAction {
  available(): boolean;
  execute(): void;
}

let handlers: Readonly<Record<string, AppAction>> = {};

export function registerAppActions(actions: Readonly<Record<string, AppAction>>): () => void {
  handlers = actions;
  return () => {
    if (handlers === actions) handlers = {};
  };
}

export function isAppActionAvailable(id: string): boolean {
  return handlers[id]?.available() ?? false;
}

export function executeAppAction(id: string): boolean {
  if (!guardOfflineAppAction(id)) return false;
  const handler = handlers[id];
  if (!handler?.available()) return false;
  handler.execute();
  return true;
}
