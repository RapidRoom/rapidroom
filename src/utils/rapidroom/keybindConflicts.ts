import { KEYBIND_DEFINITIONS, getEffectiveCombo, keybindContext } from '../keyboardUtils';

/**
 * Actions that share their key with another one. The Masks panel also answers to the photo shortcuts,
 * so only one of the two works there. That is meant for the default keys, but a surprise for a key of the
 * user's choice.
 */
export function conflictingActions(keybinds: Record<string, string[]> | undefined, osPlatform?: string): Set<string> {
  const byKey = new Map<string, Array<{ action: string; context: string }>>();
  for (const def of KEYBIND_DEFINITIONS) {
    const combo = getEffectiveCombo(def, keybinds, osPlatform);
    if (combo.length === 0) continue;
    const context = keybindContext(def);
    const key = `${context === 'masks' ? 'photo' : context}:${combo.join('+')}`;
    byKey.set(key, [...(byKey.get(key) ?? []), { action: def.action, context }]);
  }
  const conflicts = [...byKey.values()].filter(
    (same) =>
      same.length > 1 &&
      (same.length > new Set(same.map(({ context }) => context)).size ||
        same.some(({ action }) => keybinds?.[action] !== undefined)),
  );
  return new Set(conflicts.flat().map(({ action }) => action));
}
