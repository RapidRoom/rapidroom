import { useLibraryStore, findAlbumItem } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import {
  EditedStatus,
  FlagStatus,
  RawStatus,
  SortDirection,
  type SearchCriteria,
  type SmartAlbum,
  type SmartAlbumRules,
  type SortCriteria,
} from '../types/library';
import { editAlbumTree } from './albums';
import { LibraryViewMode } from '../types/settings';
import { getGroupingMode } from './groupingMode';
import { legacyFilterPills, mergeFilterPills, rapidRoomFilterCriteria } from './rapidroom/legacyFilters';

const SMART_ALBUM_RULES_VERSION = 1;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const strings = (value: unknown): string[] | null =>
  Array.isArray(value) && value.every((item) => typeof item === 'string') ? [...value] : null;

export function parseSmartAlbumRules(value: unknown): SmartAlbumRules | null {
  if (!isRecord(value) || value.version !== SMART_ALBUM_RULES_VERSION) return null;
  const { scope, filter, search, sort, grouping } = value;
  if (!isRecord(scope) || scope.type !== 'folder' || typeof scope.path !== 'string' || !scope.path) return null;
  if (!isRecord(filter) || !isRecord(search) || !isRecord(sort)) return null;

  const colors = strings(filter.colors);
  const tags = strings(search.tags);
  if (!colors || !tags || typeof filter.rating !== 'number') return null;
  if (typeof search.text !== 'string' || (search.mode !== 'AND' && search.mode !== 'OR')) return null;
  if (
    typeof sort.key !== 'string' ||
    (sort.order !== SortDirection.Ascending && sort.order !== SortDirection.Descending)
  ) {
    return null;
  }
  if (grouping !== 'off' && grouping !== 'raw' && grouping !== 'jpeg') return null;

  const rawStatus = Object.values(RawStatus).includes(filter.rawStatus as RawStatus)
    ? (filter.rawStatus as RawStatus)
    : RawStatus.All;
  const ratingOperator =
    filter.ratingOperator === 'eq' || filter.ratingOperator === 'lte' || filter.ratingOperator === 'gte'
      ? filter.ratingOperator
      : undefined;
  const editedStatus = Object.values(EditedStatus).includes(filter.editedStatus as EditedStatus)
    ? (filter.editedStatus as EditedStatus)
    : EditedStatus.All;
  const flagStatus = Object.values(FlagStatus).includes(filter.flagStatus as FlagStatus)
    ? (filter.flagStatus as FlagStatus)
    : FlagStatus.All;
  const denoiseStatus =
    filter.denoiseStatus === 'marked' || filter.denoiseStatus === 'done' || filter.denoiseStatus === 'all'
      ? filter.denoiseStatus
      : 'all';

  return {
    ...value,
    version: SMART_ALBUM_RULES_VERSION,
    scope: { ...scope, type: 'folder', path: scope.path, recursive: scope.recursive !== false },
    filter: {
      ...filter,
      colors,
      rating: filter.rating,
      rawStatus,
      ...(ratingOperator ? { ratingOperator } : {}),
      ...(typeof filter.ratingExact === 'boolean' ? { ratingExact: filter.ratingExact } : {}),
      ...(filter.editedStatus !== undefined ? { editedStatus } : {}),
      ...(filter.flagStatus !== undefined ? { flagStatus } : {}),
      ...(filter.denoiseStatus !== undefined ? { denoiseStatus } : {}),
      ...(filter.dateMismatch !== undefined ? { dateMismatch: filter.dateMismatch === true } : {}),
    },
    search: { ...search, tags, text: search.text, mode: search.mode },
    sort: { ...sort, key: sort.key, order: sort.order },
    grouping,
  };
}

export function captureSmartAlbumRules(scopePath: string, base?: SmartAlbumRules | null): SmartAlbumRules {
  const { filterCriteria, searchCriteria, sortCriteria } = useLibraryStore.getState();
  const grouping = getGroupingMode();
  const recursive = base
    ? base.scope.recursive !== false
    : useSettingsStore.getState().appSettings?.libraryViewMode !== LibraryViewMode.Flat;
  const filter = structuredClone(filterCriteria);
  const {
    noKeywords: _noKeywords,
    ratingOperator: _ratingOperator,
    ratingExact: _ratingExact,
    ...baseFilter
  } = base?.filter ?? {};
  const search = structuredClone(searchCriteria);
  const sort = structuredClone(sortCriteria);

  return {
    ...base,
    version: SMART_ALBUM_RULES_VERSION,
    scope: { ...base?.scope, type: 'folder', path: scopePath, recursive },
    filter: { ...baseFilter, ...filter },
    search: { ...base?.search, ...search },
    sort: { ...base?.sort, ...sort },
    grouping,
  };
}

export function applySmartAlbumRules(rules: SmartAlbumRules) {
  useLibraryStore.getState().setLibrary({
    filterCriteria: rapidRoomFilterCriteria(rules.filter),
    searchCriteria: {
      ...structuredClone(rules.search),
      tags: mergeFilterPills(rules.search.tags, legacyFilterPills(rules.filter)),
    } as SearchCriteria,
    sortCriteria: structuredClone(rules.sort) as SortCriteria,
    similaritySearch: null,
    smartAlbumGrouping: rules.grouping,
  });
}

export function editSmartAlbumRules(album: SmartAlbum): boolean {
  const rules = parseSmartAlbumRules(album.rules);
  if (!rules) return false;
  applySmartAlbumRules(rules);
  useUIStore.getState().setUI((state) => ({ smartAlbumEditRequest: state.smartAlbumEditRequest + 1 }));
  return true;
}

export async function saveCurrentFiltersAsSmartAlbum(name: string, scopePath: string): Promise<SmartAlbum> {
  const item: SmartAlbum = {
    type: 'smart',
    id: crypto.randomUUID(),
    name,
    rules: captureSmartAlbumRules(scopePath),
  };
  const tree = await editAlbumTree((tree) => {
    tree.push(item);
    return true;
  });
  const saved = tree && findAlbumItem(tree, item.id);
  if (saved?.type !== 'smart') throw new Error('The smart album could not be saved');
  return saved;
}

export async function updateSmartAlbumFromCurrentView(albumId: string): Promise<void> {
  const tree = await editAlbumTree((tree) => {
    const item = findAlbumItem(tree, albumId);
    if (item?.type !== 'smart') return false;
    const current = parseSmartAlbumRules(item.rules);
    if (!current) return false;
    item.rules = captureSmartAlbumRules(current.scope.path, current);
    return true;
  });
  if (!tree) throw new Error('The smart album changed or uses an unsupported rule version');
}
