import i18n from 'i18next';
import type { Preset, PresetLeftOut } from '../../types/editor';
import { cameraDisplayName } from '../developDefaults';
import { hasLightroomNumbers } from './lightroomNumbers';

type Camera = { Make?: string; Model?: string } | Record<string, string> | null | undefined;
type Words = (key: string, values?: Record<string, string>) => string;

const ITEMS = 'editor.presets.leftOut.items';
/** More names than these only make the tooltip longer. */
const MAX_OTHER_NAMES = 3;

const words: Words = (key, values) => String(i18n.t(key as never, values as never) || key);
/** The assistant's tools speak English, whatever the app's language is. */
export const englishWords: Words = (key, values) => words(key, { ...values, lng: 'en' });

const leftOutItem = (key: string, say: Words = words) =>
  say(`${ITEMS}.${i18n.exists(`${ITEMS}.${key}`) ? key : 'other'}`);

function leftOutItems(items: PresetLeftOut[], say: Words): string {
  const names = new Map<string, string[]>();
  for (const { key, name } of items) {
    if (key === 'olderImport') continue;
    const label = leftOutItem(key, say);
    names.set(label, [...(names.get(label) ?? []), ...(name ? [name] : [])]);
  }
  return [...names]
    .map(([label, known]) => {
      const shown = known.slice(0, MAX_OTHER_NAMES).join(', ');
      return shown ? `${label} (${shown}${known.length > MAX_OTHER_NAMES ? ' …' : ''})` : label;
    })
    .join(', ');
}

/** What the Lightroom preset had and RapidRoom left out, in words. */
export function presetLeftOutText(preset: Preset, say: Words = words): string | null {
  const items = leftOutItems(preset.leftOut ?? [], say);
  const parts = [
    items && say('editor.presets.leftOut.notTakenOver', { items }),
    preset.leftOut?.some(({ key }) => key === 'olderImport') && say('editor.presets.leftOut.olderImport'),
  ].filter(Boolean);
  return parts.length ? parts.join(' ') : null;
}

/** For pointing at the preset. */
export const presetHint = (preset: Preset): string | null =>
  [hasLightroomNumbers(preset) && words('editor.presets.leftOut.lightroomNumbers'), presetLeftOutText(preset)]
    .filter(Boolean)
    .join(' ') || null;

const plain = (name: string) => name.toLowerCase().replace(/[^\p{L}\p{N}]/gu, '');

/**
 * Lightroom writes "Sony ILCE-7C", the photo says "SONY" and "ILCE-7C". Of a maker like "OLYMPUS IMAGING CORP."
 * Lightroom writes only the first word.
 */
const isFromCamera = (wanted: string, camera: Camera) => {
  const model = camera?.Model?.trim() ?? '';
  if (!model) return false;
  const make = camera?.Make?.trim() ?? '';
  const names = [model, `${make} ${model}`, `${make.split(/\s+/)[0]} ${model}`];
  return names.some((name) => plain(name) === plain(wanted));
};

/** Why the preset can't be applied to a photo of this camera. */
export function presetUnavailableReason(preset: Preset, camera?: Camera, say: Words = words): string | null {
  const reason = preset.unavailableReason;
  if (reason === 'nothingUsable' || reason === 'importAgain') {
    return [say(`editor.presets.leftOut.${reason}`), reason === 'nothingUsable' ? presetLeftOutText(preset, say) : null]
      .filter(Boolean)
      .join(' ');
  }
  if (reason) return reason;
  const wanted = preset.cameraModelRestriction;
  if (!wanted || isFromCamera(wanted, camera)) return null;
  const model = camera?.Model?.trim();
  return model
    ? say('editor.presets.leftOut.otherCamera', {
        camera: wanted,
        photoCamera: cameraDisplayName({ make: camera?.Make ?? '', model }),
      })
    : say('editor.presets.leftOut.unknownCamera', { camera: wanted });
}

export interface PresetImportSummary {
  imported: number;
  partly: number;
  blocked: number;
  leftOut: [key: string, count: number][];
}

export function presetImportMessage({ imported, partly, blocked, leftOut }: PresetImportSummary): string | null {
  if (!imported) return null;
  const items = leftOut
    .filter(([key]) => key !== 'olderImport')
    .map(([key, count]) => `${leftOutItem(key)}: ${count}`)
    .join(', ');
  return [
    words('editor.presets.leftOut.imported', { count: String(imported) }),
    partly > 0 && words('editor.presets.leftOut.partly', { count: String(partly), items }),
    blocked > 0 && words('editor.presets.leftOut.blocked', { count: String(blocked) }),
  ]
    .filter(Boolean)
    .join(' ');
}
