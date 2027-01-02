import { ImageFlag } from '../../types/library';
import { stepSnapshot, type MetadataValues, type StepSnapshot } from '../filterExitUndo';

/** Stars, flag and color label that photos get. What is left out stays. */
export interface GivenValues {
  rating?: number;
  flag?: ImageFlag | null;
  colorLabel?: string | null;
}

export const withValues = (before: MetadataValues, { rating, flag, colorLabel }: GivenValues): MetadataValues =>
  new Map(
    [...before].map(([path, value]) => {
      const next = { ...value };
      if (rating !== undefined) next.rating = rating;
      if (flag !== undefined) next.flag = flag;
      // Stars take a rejected photo back.
      else if (rating && value.flag === ImageFlag.Reject) next.flag = null;
      if (colorLabel !== undefined) next.color = colorLabel;
      return [path, next];
    }),
  );

/** One side of a step: only the photos that it changes. */
export const changedValues = (values: MetadataValues, other: MetadataValues): StepSnapshot =>
  new Map([...stepSnapshot(values, other)].filter(([path, { changed }]) => other.has(path) && changed.length > 0));
