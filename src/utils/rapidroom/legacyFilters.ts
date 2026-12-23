import { EditedStatus, FlagStatus, RawStatus, type FilterCriteria } from '../../types/library';
import { samePill } from '../libraryFilter';

const RATING_SYMBOLS = { gte: '>=', lte: '<=', eq: ':' } as const;

export const legacyFilterPills = (filter: Partial<FilterCriteria>) => {
  const pills: string[] = [];
  if (filter.rating === -1) pills.push('rating:0');
  else if ((filter.rating ?? 0) > 0) {
    pills.push(`rating${RATING_SYMBOLS[filter.ratingOperator ?? (filter.ratingExact ? 'eq' : 'gte')]}${filter.rating}`);
  }
  if (filter.rawStatus === RawStatus.RawOnly) pills.push('type:raw');
  if (filter.rawStatus === RawStatus.NonRawOnly) pills.push('-type:raw');
  if (filter.editedStatus === EditedStatus.EditedOnly) pills.push('edited:yes');
  if (filter.editedStatus === EditedStatus.UneditedOnly) pills.push('edited:no');
  if (filter.flagStatus === FlagStatus.Picked) pills.push('flag:pick');
  if (filter.flagStatus === FlagStatus.Unflagged) pills.push('flag:none');
  if (filter.flagStatus === FlagStatus.Rejected) pills.push('flag:reject');
  if (filter.flagStatus === FlagStatus.ExcludeRejected) pills.push('-flag:reject');
  (filter.colors ?? []).forEach((color) => pills.push(`label:${color}`));
  if (filter.noKeywords) pills.push('kw:none');
  return pills;
};

export const mergeFilterPills = (...groups: string[][]) =>
  groups.flat().filter((pill, index, all) => all.findIndex((candidate) => samePill(candidate, pill)) === index);

export const rapidRoomFilterCriteria = (filter: Partial<FilterCriteria>): FilterCriteria => ({
  colors: [],
  rating: 0,
  rawStatus: RawStatus.All,
  editedStatus: EditedStatus.All,
  flagStatus: FlagStatus.All,
  ...(filter.denoiseStatus !== undefined ? { denoiseStatus: filter.denoiseStatus } : {}),
  ...(filter.dateMismatch !== undefined ? { dateMismatch: filter.dateMismatch } : {}),
  ...(filter.sharpness !== undefined ? { sharpness: filter.sharpness } : {}),
  ...(filter.sharpnessLevel !== undefined ? { sharpnessLevel: filter.sharpnessLevel } : {}),
});

export const persistedFilterCriteria = (filter: Partial<FilterCriteria>): Partial<FilterCriteria> => ({
  ...(filter.denoiseStatus !== undefined ? { denoiseStatus: filter.denoiseStatus } : {}),
  ...(filter.dateMismatch !== undefined ? { dateMismatch: filter.dateMismatch } : {}),
  ...(filter.sharpnessLevel !== undefined ? { sharpnessLevel: filter.sharpnessLevel } : {}),
});

export const migrateLegacyFilterSettings = <
  T extends {
    libraryFilter?: string[];
    filterCriteria?: Partial<FilterCriteria>;
  },
>(
  settings: T,
): T => {
  if (!settings.filterCriteria) return settings;
  const libraryFilter = mergeFilterPills(settings.libraryFilter ?? [], legacyFilterPills(settings.filterCriteria));
  const persisted = persistedFilterCriteria(settings.filterCriteria);
  const filterCriteria = Object.keys(persisted).length > 0 ? persisted : undefined;
  if (
    JSON.stringify(settings.libraryFilter ?? []) === JSON.stringify(libraryFilter) &&
    JSON.stringify(settings.filterCriteria) === JSON.stringify(filterCriteria)
  )
    return settings;
  return { ...settings, libraryFilter, filterCriteria };
};
