import { TFunction } from 'i18next';

type Method = 'best' | 'fast' | 'okeinla' | 'nind' | 'bm3d' | 'raw9';

/** What a method is good for, in one line. */
export const aboutDenoiseMethod = (t: TFunction, method: Method): string =>
  ({
    best: t('modals.denoise.aboutBest'),
    fast: t('modals.denoise.aboutFast'),
    okeinla: t('modals.denoise.aboutOkeinla'),
    nind: t('modals.denoise.aboutNind'),
    bm3d: t('modals.denoise.aboutBm3d'),
    raw9: t('modals.denoise.aboutRaw9'),
  })[method];

const KEY = 'rapidroom.denoiseMethod';

/** Kept apart: what was used on a JPEG says nothing about raws that Best can work on. */
type Photos = 'bayer' | 'other';

const remembered = (): Partial<Record<Photos, unknown>> => {
  try {
    return (JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<Record<Photos, unknown>> | null) ?? {};
  } catch {
    return {};
  }
};

export const rememberedDenoiseMethod = (photos: Photos) => remembered()[photos];

export function rememberDenoiseMethod(photos: Photos, method: string) {
  try {
    localStorage.setItem(KEY, JSON.stringify({ ...remembered(), [photos]: method }));
  } catch {
    // Without storage the window starts with Best.
  }
}
