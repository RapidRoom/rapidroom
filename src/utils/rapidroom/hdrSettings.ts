import { DEFAULT_MERGE_SETTINGS, HDR_DEGHOST_LEVELS, HdrSettings } from '../../types/library';

const KEY = 'rapidroom.hdrMerge';

/** The last used HDR settings, limited to values this version knows. */
export function rememberedHdrSettings(): HdrSettings {
  const defaults = DEFAULT_MERGE_SETTINGS.hdr;
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<HdrSettings>;
    return {
      autoCrop: typeof saved.autoCrop === 'boolean' ? saved.autoCrop : defaults.autoCrop,
      deghost: HDR_DEGHOST_LEVELS.find((level) => level === saved.deghost) ?? defaults.deghost,
    };
  } catch {
    return defaults;
  }
}

export function rememberHdrSettings({ autoCrop, deghost }: HdrSettings) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ autoCrop, deghost }));
  } catch {
    // Without storage every merge starts with the defaults.
  }
}
