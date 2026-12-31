import {
  KEYBIND_DEFINITIONS,
  PANEL_CONTEXTS,
  getEffectiveCombo,
  keybindContext,
  type KeybindContext,
} from '../keyboardUtils';

/**
 * Actions that share their key with another one. The Masks and Inpainting panels also answer to the photo
 * shortcuts, so only one of the two works there. That is meant for the default keys, but a surprise for a key of
 * the user's choice.
 */
export function conflictingActions(keybinds: Record<string, string[]> | undefined, osPlatform?: string): Set<string> {
  const byKey = new Map<string, Array<{ action: string; context: KeybindContext }>>();
  for (const def of KEYBIND_DEFINITIONS) {
    const combo = getEffectiveCombo(def, keybinds, osPlatform);
    if (combo.length === 0) continue;
    const key = combo.join('+');
    byKey.set(key, [...(byKey.get(key) ?? []), { action: def.action, context: keybindContext(def) }]);
  }
  const isPanelOverPhoto = (a: KeybindContext, b: KeybindContext) => PANEL_CONTEXTS.has(a) && b === 'photo';
  const isChosen = (action: string) => keybinds?.[action] !== undefined;
  const conflicts = new Set<string>();
  for (const same of byKey.values()) {
    for (const a of same) {
      const clashes = same.some(
        (b) =>
          a !== b &&
          (a.context === b.context ||
            ((isPanelOverPhoto(a.context, b.context) || isPanelOverPhoto(b.context, a.context)) &&
              (isChosen(a.action) || isChosen(b.action)))),
      );
      if (clashes) conflicts.add(a.action);
    }
  }
  return conflicts;
}
