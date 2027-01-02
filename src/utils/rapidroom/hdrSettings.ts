import { DEFAULT_MERGE_SETTINGS, HDR_DEGHOST_LEVELS, HdrSettings } from '../../types/library';

const KEY = 'rapidroom.hdrMerge';

/** The defaults with the last used ghost level, if this version knows it. */
export function rememberedHdrSettings(): HdrSettings {
  const defaults = DEFAULT_MERGE_SETTINGS.hdr;
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<HdrSettings>;
    return {
      ...defaults,
      deghost: HDR_DEGHOST_LEVELS.find((level) => level === saved.deghost) ?? defaults.deghost,
    };
  } catch {
    return defaults;
  }
}

/** For a merge without the window. The window starts with its usual crop instead of the last one. */
export function lastHdrSettings(): HdrSettings {
  const settings = rememberedHdrSettings();
  try {
    const { autoCrop } = JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<HdrSettings>;
    return { ...settings, autoCrop: typeof autoCrop === 'boolean' ? autoCrop : settings.autoCrop };
  } catch {
    return settings;
  }
}

export function rememberHdrSettings({ autoCrop, deghost }: HdrSettings) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ autoCrop, deghost }));
  } catch {
    // Without storage every merge starts with the defaults.
  }
}
