import { useSettingsStore } from '../../store/useSettingsStore';
import type { AppSettings } from '../../types/settings';

type Change = Partial<AppSettings> | ((settings: AppSettings) => AppSettings);

let changes: Change[] = [];

/**
 * Changes some settings and keeps the rest. All changes of one tick become one save, made on top of the
 * newest settings: effects of the same commit would otherwise save from the same old copy and undo each other.
 */
export const patchSettings = (change: Change) => {
  changes.push(change);
  if (changes.length > 1) return;
  queueMicrotask(() => {
    const pending = changes;
    changes = [];
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (!appSettings) return;
    void handleSettingsChange(
      pending.reduce<AppSettings>(
        (settings, next) => (typeof next === 'function' ? next(settings) : { ...settings, ...next }),
        appSettings,
      ),
    );
  });
};
