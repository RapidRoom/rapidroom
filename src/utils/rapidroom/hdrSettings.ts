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

export function rememberHdrSettings({ deghost }: HdrSettings) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ deghost }));
  } catch {
    // Without storage every merge starts with the defaults.
  }
}
