import type { Preset } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { sameAdjustmentValue } from '../editHistory';
import { resolveWhiteBalance, type WhiteBalance } from '../whiteBalance';

// #1363: a preset from Lightroom keeps Lightroom's numbers. What they become is different for a raw photo, a
// JPEG and the rest, and rapidroom_lightroom_numbers.rs has worked it out for each of the three, with the
// function of the import of edits. Here the right one is taken, when the photo is known.

const KEY = 'lightroomNumbers';

interface PhotoValues {
  values: Partial<Adjustments>;
  /** `[Amount, value]` for what isn't simply half as large at half the Amount. */
  amounts?: Record<string, [amount: number, value: number][]>;
  /** Only the temperature or only the tint: the other one stays as the photo has it. */
  whiteBalance?: Partial<WhiteBalance>;
}
type PhotoKind = 'raw' | 'jpeg' | 'other';
interface LightroomNumbers {
  settings: Record<string, string>;
  photo: Record<PhotoKind, PhotoValues>;
}

/** What a preset needs to know of the photo. An image in the Editor has all of it. */
export interface PresetPhoto {
  width: number;
  height: number;
  path?: string;
  isRaw?: boolean;
  asShotWhiteBalance?: WhiteBalance | null;
}

const numbersOf = (adjustments: Partial<Adjustments>): LightroomNumbers | undefined => adjustments[KEY];

export const hasLightroomNumbers = ({ adjustments }: Pick<Preset, 'adjustments'>) => !!numbersOf(adjustments);

/**
 * Whether the photo's own white balance has to be read from its file: at full Amount a whole white balance of
 * the preset replaces it.
 */
export const needsOwnWhiteBalance = ({ adjustments }: Pick<Preset, 'adjustments'>, amount: number) => {
  const raw = numbersOf(adjustments)?.photo.raw;
  return !!raw?.whiteBalance || (amount !== 100 && !!(raw?.values ?? adjustments).whiteBalance);
};

const kindOf = (photo: Pick<PresetPhoto, 'path' | 'isRaw'> | null): PhotoKind => {
  if (photo?.isRaw) return 'raw';
  return /\.jpe?g$/i.test(photo?.path?.split('?vc=')[0] ?? '') ? 'jpeg' : 'other';
};

const valueAt = (points: [number, number][], amount: number) => {
  const end = points.findIndex(([at]) => at >= amount);
  if (end < 1) return points.at(end)![1];
  const [[fromAt, from], [toAt, to]] = [points[end - 1], points[end]];
  return from + ((to - from) * (amount - fromAt)) / (toAt - fromAt);
};

/**
 * The preset's adjustments for this photo. Lightroom's Amount makes its own numbers weaker, so with an
 * `amount` the values are those that a mix at this Amount turns into the right ones. A temperature or a tint
 * alone is a distance until the photo's own white balance is known, from `before` and the photo.
 */
export function forPhoto(
  adjustments: Partial<Adjustments>,
  photo: Pick<PresetPhoto, 'path' | 'isRaw' | 'asShotWhiteBalance'> | null,
  amount = 100,
  before?: Adjustments,
): Partial<Adjustments> {
  const numbers = numbersOf(adjustments);
  if (!numbers) return adjustments;
  const ofPhoto = new Set([KEY, ...Object.values(numbers.photo).flatMap(({ values }) => Object.keys(values))]);
  const { values, amounts, whiteBalance } = numbers.photo[kindOf(photo)];
  const result: Partial<Adjustments> = {
    ...Object.fromEntries(Object.entries(adjustments).filter(([key]) => !ofPhoto.has(key))),
    ...values,
  };
  if (amount > 0 && amount !== 100)
    for (const [key, points] of Object.entries(amounts ?? {}))
      result[key] = (valueAt(points, Math.min(200, amount)) * 100) / amount;
  const start = before && (before.whiteBalance ?? photo?.asShotWhiteBalance);
  if (whiteBalance && start) {
    const own = resolveWhiteBalance(start, before);
    Object.assign(result, { temperature: 0, tint: 0, whiteBalance: { ...own, ...whiteBalance } });
  }
  return result;
}

/** For a Style of a photo: this photo's values, and the numbers for when it goes to another photo. */
export const withPhotoValues = (adjustments: Partial<Adjustments>, photo: PresetPhoto): Partial<Adjustments> => {
  const numbers = numbersOf(adjustments);
  return numbers ? { ...forPhoto(adjustments, photo), [KEY]: numbers } : adjustments;
};

/** A mask has no white balance of its own, only a distance from the photo's. */
export const forMask = (
  adjustments: Partial<Adjustments>,
  photo: Pick<PresetPhoto, 'path' | 'isRaw'> | null,
): Partial<Adjustments> => {
  if (!numbersOf(adjustments)) return adjustments;
  const { whiteBalance, ...values } = forPhoto(adjustments, photo);
  const { temperature, tint } = adjustments;
  return whiteBalance ? { ...values, temperature, tint } : values;
};

/** Their neutral value says something: the photo's own one goes, or the JPEG rules are made for it. */
const NEVER_NEUTRAL = ['whiteBalance', 'temperature', 'tint', 'toneMapper'];

/** Without the values that change nothing, as a Tool has it. */
export function withoutNeutral(adjustments: Partial<Adjustments>): Partial<Adjustments> {
  const numbers = numbersOf(adjustments);
  const sets = [adjustments, ...Object.values(numbers?.photo ?? {}).map(({ values }) => values)];
  const isNeutral = (key: string) =>
    !(numbers && NEVER_NEUTRAL.includes(key)) &&
    sets.every((set) => !(key in set) || sameAdjustmentValue(set[key], INITIAL_ADJUSTMENTS[key]));
  const keep = <T extends object>(values: T) =>
    Object.fromEntries(Object.entries(values).filter(([key]) => !isNeutral(key))) as T;
  const kept = keep(adjustments);
  if (!numbers) return kept;
  const photo = Object.fromEntries(
    Object.entries(numbers.photo).map(([kind, { values, amounts, ...rest }]) => [
      kind,
      { ...rest, values: keep(values), ...(amounts && { amounts: keep(amounts) }) },
    ]),
  );
  return { ...kept, [KEY]: { ...numbers, photo } };
}
