import { useEffect, useMemo } from 'react';
import { captureSortTime, type FolderDateWindow } from '../utils/captureTime';
import { isDateMismatch, useFolderDateStore } from '../utils/folderDates';
import { compareSharpness, matchesSharpnessFilter } from '../utils/focusScores';
import { useFocusScoreStore } from '../store/useFocusScoreStore';
import { collapseStacks } from '../utils/photoStacks';
import { selectSmartAlbumGrouping } from '../store/useLibraryStore';
import { invoke } from '@tauri-apps/api/core';
import debounce from 'lodash.debounce';
import { SearchCriteria, SearchMatches, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { systemViewId } from '../store/useNavigatorStore';
import { reviewKindOf, shownGroups, useReviewStore } from '../store/useReviewStore';
import { Invokes } from '../types/invokes';
import {
  EditedStatus,
  ExifSortValues,
  FilterCriteria,
  FlagStatus,
  RawStatus,
  ImageFlag,
  SortDirection,
  ImageFile,
  RatingOperator,
} from '../types/library';
import { AppSettings, GroupingMode, LibraryViewMode } from '../types/settings';
import { buildImageGroups, GroupBadgeInfo, GroupId } from '../utils/imageGrouping';
import { compilePills } from '../utils/libraryFilter';
import { loadSortValues } from '../utils/thumbnails';
import { filtersByValues, settledSort, usePendingValues } from '../utils/rapidroom/pendingValues';

const SEARCH_DEBOUNCE_MS = 120;
const ALBUM_PREFIX = 'Album: ';

const withTyped = (terms: Array<string>, text: string) => {
  const typed = text.trim();
  return [...terms, typed && terms.length > 0 ? `(${typed})` : typed].filter(Boolean).join(' ');
};

const serverQuery = ({ tags, text }: SearchCriteria) => withTyped(compilePills(tags).server, text);

const viewRule = ({ tags, text }: SearchCriteria) => withTyped(compilePills(tags).rule, text);

export const currentViewRule = () => viewRule(useLibraryStore.getState().searchCriteria);

interface SearchState {
  currentFolderPath: string | null;
  activeAlbumId: string | null;
  searchCriteria: SearchCriteria;
  searchMatches: SearchMatches | null;
}

type ViewSettings =
  | Pick<AppSettings, 'grouping' | 'groupEditedFiles' | 'libraryViewMode' | 'folderCaptureTimeShiftMinutes'>
  | null
  | undefined;

const currentQuery = (state: SearchState) => serverQuery(state.searchCriteria);

const searchScopeKey = (libraryState: SearchState, appSettings: ViewSettings) => {
  const folder = libraryState.currentFolderPath;
  if (!folder) return null;
  if (folder.startsWith(ALBUM_PREFIX)) return `album:${libraryState.activeAlbumId ?? folder}`;
  return `${appSettings?.libraryViewMode === LibraryViewMode.Recursive ? 'tree' : 'folder'}:${folder}`;
};

const searchFilterOf = (libraryState: SearchState, appSettings: ViewSettings): Set<string> | null | undefined => {
  if (!currentQuery(libraryState)) return null;
  const answer = libraryState.searchMatches;
  return answer && answer.scope === searchScopeKey(libraryState, appSettings) ? answer.paths : undefined;
};

export const isSearchPending = (libraryState: SearchState, appSettings: ViewSettings) => {
  const query = currentQuery(libraryState);
  const scope = searchScopeKey(libraryState, appSettings);
  const answer = libraryState.searchMatches;
  return !!query && !!scope && (answer?.query !== query || answer.scope !== scope);
};

let searchGeneration = 0;
let answeredGeneration = 0;
let lastRequestKey: string | null = null;

const storeSearchAnswer = (generation: number, query: string, scope: string, paths: Set<string> | null) => {
  const state = useLibraryStore.getState();
  if (
    generation < answeredGeneration ||
    query !== currentQuery(state) ||
    scope !== searchScopeKey(state, useSettingsStore.getState().appSettings)
  )
    return;
  answeredGeneration = generation;
  state.setLibrary({ searchMatches: { query, scope, paths } });
};

export const runLibrarySearch = (): Promise<void> => {
  const generation = ++searchGeneration;
  const state = useLibraryStore.getState();
  const { currentFolderPath, imageList, isViewLoading, searchMatches, setLibrary } = state;
  const appSettings = useSettingsStore.getState().appSettings;
  const query = currentQuery(state);
  const scope = searchScopeKey(state, appSettings);
  if (!scope || !currentFolderPath) {
    if (searchMatches) setLibrary({ searchMatches: null });
    return Promise.resolve();
  }
  if (!query) {
    if (searchMatches?.query || searchMatches?.scope !== scope) storeSearchAnswer(generation, '', scope, null);
    return Promise.resolve();
  }
  const isAlbum = currentFolderPath.startsWith(ALBUM_PREFIX);
  if (isAlbum && isViewLoading) return Promise.resolve();
  const request =
    state.activeAlbumId === systemViewId('all')
      ? { library: true }
      : isAlbum
        ? { paths: imageList.map((image) => image.path) }
        : { folder: currentFolderPath, recursive: appSettings?.libraryViewMode === LibraryViewMode.Recursive };
  lastRequestKey = `${scope}\n${query}`;
  return invoke<Array<string>>(Invokes.LibraryQuery, { query, scope: request }).then(
    (paths) => storeSearchAnswer(generation, query, scope, new Set(paths)),
    (err) => {
      console.error('Library search failed:', err);
      storeSearchAnswer(generation, query, scope, null);
    },
  );
};

const scheduleLibrarySearch = debounce(runLibrarySearch, SEARCH_DEBOUNCE_MS, { maxWait: SEARCH_DEBOUNCE_MS * 4 });

export const refreshLibrarySearch = () => {
  const state = useLibraryStore.getState();
  const query = currentQuery(state);
  const scope = searchScopeKey(state, useSettingsStore.getState().appSettings);
  if (query && (state.searchMatches?.scope === scope || lastRequestKey === `${scope}\n${query}`)) {
    scheduleLibrarySearch();
  } else {
    scheduleLibrarySearch.cancel();
    runLibrarySearch();
  }
};

const nameCollator = new Intl.Collator(undefined, { numeric: true });

const compareFolders = (pathA: string, pathB: string): number => {
  const folderOf = (path: string) => path.split('?vc=')[0].split(/[\\/]/).slice(0, -1);
  const a = folderOf(pathA);
  const b = folderOf(pathB);
  for (let i = 0; i < Math.min(a.length, b.length); i++) {
    // The numeric collator reads "Trip 01" and "Trip 1" as equal; the tie-break keeps two folders apart.
    const order = nameCollator.compare(a[i], b[i]) || a[i].localeCompare(b[i]);
    if (order !== 0) return order;
  }
  return a.length - b.length;
};

const normalizeExifDate = (val: string | undefined): string =>
  val ? val.trim().replace(/^(\d{4})[:-](\d{2})[:-](\d{2})[T ]?/, '$1-$2-$3 ') : '';

const EXIF_SORT_KEYS = new Set(['date_taken', 'folder_date', 'iso', 'shutter_speed', 'aperture', 'focal_length']);
const NUMERIC_SORT_KEYS = new Set(['iso', 'shutter_speed', 'aperture', 'focal_length', 'rating']);
const NO_EXIF: Record<string, ExifSortValues> = {};
const NO_WINDOWS: Record<string, FolderDateWindow | null> = {};

export const matchesRatingFilter = (rating: number, filter: number, operator: RatingOperator = 'gte') => {
  if (filter === -1) return rating === 0;
  if (filter <= 0) return true;
  if (operator === 'eq') return rating === filter;
  if (operator === 'lte') return rating <= filter;
  return rating >= filter;
};

export const matchesFlagFilter = (flag: ImageFlag | null, status: FlagStatus | undefined) => {
  if (status === FlagStatus.Unflagged) return !flag;
  if (status === FlagStatus.Picked) return flag === ImageFlag.Pick;
  if (status === FlagStatus.ExcludeRejected) return flag !== ImageFlag.Reject;
  if (status === FlagStatus.Rejected) return flag === ImageFlag.Reject;
  return true;
};

const colorLabelOf = (tags: string[] | null | undefined) => tags?.find((tag) => tag.startsWith('color:'))?.slice(6);

export const matchesColorFilter = (
  labelOrTags: string | string[] | null | undefined,
  colors: Array<string> | undefined,
) => {
  if (!colors || colors.length === 0) return true;
  const label = Array.isArray(labelOrTags) ? colorLabelOf(labelOrTags) : labelOrTags;
  return label ? colors.includes(label) : colors.includes('none');
};

export interface GroupedLibrary {
  displayList: ImageFile[];
  badges: Map<GroupId, GroupBadgeInfo> | null;
}

const ADVANCED_QUERY_REGEX =
  /^(iso|aperture|f|shutter|s|focal|mm|rating|color|camera|make|model|lens)(?=\s*[:<>=])\s*(?::)?\s*(>=|<=|>|<|=)?\s*(.+)$/i;

const parseShutter = (val: string | undefined): number => {
  if (!val) return 0;
  const cleanVal = val.replace(/s/i, '').trim();
  const parts = cleanVal.split('/');
  if (parts.length === 2) {
    const num = parseFloat(parts[0]);
    const den = parseFloat(parts[1]);
    return den !== 0 ? num / den : 0;
  }
  const numVal = parseFloat(cleanVal);
  return isNaN(numVal) ? 0 : numVal;
};

const parseAperture = (val: string | undefined): number => {
  if (!val) return 0;
  const match = val.match(/(\d+(\.\d+)?)/);
  const numVal = match ? parseFloat(match[0]) : 0;
  return isNaN(numVal) ? 0 : numVal;
};

const parseFocalLength = (val: string | undefined): number => {
  if (!val) return 0;
  const match = val.match(/(\d+(\.\d+)?)/);
  if (!match) return 0;
  const numVal = parseFloat(match[0]);
  return isNaN(numVal) ? 0 : numVal;
};

type ParsedTag =
  | { type: 'normal'; value: string; raw: string }
  | { type: 'query'; field: string; operator: string; value: string; raw: string };

function localSearch(libraryState: FilterState) {
  const { searchCriteria, imageRatings } = libraryState;
  const exifByPath = libraryState.exifByPath ?? {};
  const { tags: searchTags, text: searchText, mode: searchMode } = searchCriteria;
  const lowerCaseSearchText = searchText.trim().toLowerCase();

  const parsedTags: ParsedTag[] = searchTags.map((tag: string) => {
    const match = tag.match(ADVANCED_QUERY_REGEX);
    if (match) {
      const operator = match[2] || '=';
      return { type: 'query', field: match[1].toLowerCase(), operator, value: match[3].toLowerCase(), raw: tag };
    }
    return { type: 'normal', value: tag.toLowerCase(), raw: tag };
  });

  const evaluateQuery = (q: Extract<ParsedTag, { type: 'query' }>, image: ImageFile) => {
    const { field, operator, value } = q;
    const exif = exifByPath[image.path] ?? image.exif;

    if (['iso', 'aperture', 'f', 'shutter', 's', 'focal', 'mm', 'rating'].includes(field)) {
      let imgVal = 0;
      let qVal = parseFloat(value);

      if (field === 'iso') imgVal = parseInt(exif?.PhotographicSensitivity || exif?.ISOSpeedRatings || '0', 10) || 0;
      else if (field === 'aperture' || field === 'f') imgVal = parseAperture(exif?.FNumber);
      else if (field === 'focal' || field === 'mm') imgVal = parseFocalLength(exif?.FocalLength);
      else if (field === 'rating') imgVal = imageRatings[image.path] || 0;
      else if (field === 'shutter' || field === 's') {
        imgVal = parseShutter(exif?.ExposureTime);
        qVal = parseShutter(value);
      }

      switch (operator) {
        case '>':
          return imgVal > qVal;
        case '<':
          return imgVal < qVal;
        case '>=':
          return imgVal >= qVal;
        case '<=':
          return imgVal <= qVal;
        case '=':
        case ':':
          return imgVal === qVal;
        default:
          return false;
      }
    } else {
      let imgStr = '';
      if (field === 'camera' || field === 'make' || field === 'model') {
        imgStr = `${exif?.Make || ''} ${exif?.Model || ''}`.toLowerCase();
      } else if (field === 'lens') {
        imgStr = String(`${exif?.LensModel || ''} ${exif?.Lens || ''} ${exif?.LensMake || ''}`).toLowerCase();
      } else if (field === 'color') {
        imgStr =
          (image.tags ?? image.keywords?.map((path) => path.join('|')) ?? [])
            .find((t: string) => t.startsWith('color:'))
            ?.substring(6) || '';
      }

      return operator === '=' || operator === ':' ? imgStr.includes(value) : false;
    }
  };

  const similarityScores = libraryState.similaritySearch?.scores ?? null;
  const isSearchActive = parsedTags.length > 0 || lowerCaseSearchText !== '' || similarityScores !== null;

  const matchesSearch = (image: ImageFile): boolean => {
    if (!isSearchActive) return true;
    if (similarityScores && similarityScores[image.path] === undefined) return false;

    const lowerCaseImageTags = (image.tags ?? image.keywords?.map((path) => path.join('|')) ?? []).map((t) =>
      t.toLowerCase().replace('user:', ''),
    );
    const filename = image?.path?.split(/[\\/]/)?.pop()?.toLowerCase() || '';

    let tagsMatch = true;
    if (parsedTags.length > 0) {
      const evaluateTag = (parsedTag: ParsedTag) => {
        if (parsedTag.type === 'normal') {
          return lowerCaseImageTags.some((imgTag) => imgTag.includes(parsedTag.value));
        }
        return evaluateQuery(parsedTag, image);
      };

      if (searchMode === 'OR') {
        tagsMatch = parsedTags.some((pt) => evaluateTag(pt));
      } else {
        tagsMatch = parsedTags.every((pt) => evaluateTag(pt));
      }
    }

    let textMatch = true;
    if (lowerCaseSearchText !== '') {
      textMatch =
        filename.includes(lowerCaseSearchText) || lowerCaseImageTags.some((t) => t.includes(lowerCaseSearchText));
    }

    return tagsMatch && textMatch;
  };

  return matchesSearch;
}
interface FilterState extends SearchState {
  exifByPath?: Record<string, Record<string, string>>;
  folderDateWindows?: Record<string, FolderDateWindow | null>;
  imageList: ImageFile[];
  imageRatings: Record<string, number>;
  pathFilter: Set<string> | null;
  filterCriteria?: FilterCriteria;
  denoiseStatuses?: Record<string, { marked: boolean; denoised: boolean }>;
  focusScores?: ReturnType<typeof useFocusScoreStore.getState>['scores'];
  similaritySearch?: import('../store/useLibraryStore').SimilaritySearch | null;
}

function filterLibrary(libraryState: FilterState, appSettings: ViewSettings): ImageFile[] {
  const { imageList, imageRatings, searchCriteria, pathFilter } = libraryState;

  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const isGroupingActive = groupingMode !== 'off';

  const { client } = compilePills(searchCriteria.tags);
  const filterCriteria = libraryState.filterCriteria ?? { colors: [], rating: 0, rawStatus: RawStatus.All };
  const focusScores = libraryState.focusScores ?? {};
  const exifByPath = libraryState.exifByPath ?? {};
  const captureShifts = appSettings?.folderCaptureTimeShiftMinutes;
  // Callers that pass the raw library state (navigation, undo) read the loaded windows directly.
  const folderDateWindows = libraryState.folderDateWindows ?? useFolderDateStore.getState().windows;
  const needsValues = filtersByValues(libraryState.filterCriteria, searchCriteria.tags);
  const matchesFilter = (image: ImageFile): boolean => {
    if (needsValues && image.is_pending) return false;
    if (filterCriteria.dateMismatch && !isDateMismatch(image, folderDateWindows, exifByPath, captureShifts))
      return false;
    if (filterCriteria.denoiseStatus === 'marked' && !libraryState.denoiseStatuses?.[image.path]?.marked) return false;
    if (filterCriteria.denoiseStatus === 'done' && !libraryState.denoiseStatuses?.[image.path]?.denoised) return false;
    if (
      !matchesRatingFilter(
        imageRatings[image.path] || 0,
        filterCriteria.rating,
        filterCriteria.ratingOperator ?? (filterCriteria.ratingExact ? 'eq' : 'gte'),
      )
    )
      return false;

    if (filterCriteria.rawStatus && filterCriteria.rawStatus !== RawStatus.All) {
      if (filterCriteria.rawStatus === RawStatus.RawOnly && !image.is_raw) return false;
      if (filterCriteria.rawStatus === RawStatus.NonRawOnly && image.is_raw) return false;
    }

    if (filterCriteria.editedStatus && filterCriteria.editedStatus !== EditedStatus.All) {
      if (filterCriteria.editedStatus === EditedStatus.EditedOnly && !image.is_edited) return false;
      if (filterCriteria.editedStatus === EditedStatus.UneditedOnly && image.is_edited) return false;
    }

    if (!matchesFlagFilter(image.flag, filterCriteria.flagStatus)) return false;

    if (!matchesSharpnessFilter(focusScores[image.path], filterCriteria.sharpness, filterCriteria.sharpnessLevel))
      return false;

    return matchesColorFilter(image.label ?? colorLabelOf(image.tags), filterCriteria.colors);
  };

  const searchFilter = searchFilterOf(libraryState, appSettings);
  const matches: Set<string> | null =
    searchFilter === undefined
      ? new Set(imageList.filter(localSearch(libraryState)).map((image) => image.path))
      : searchFilter;

  let processedList = imageList.filter(
    (image: ImageFile) =>
      (!pathFilter || pathFilter.has(image.path)) &&
      (!libraryState.similaritySearch || image.path in libraryState.similaritySearch.scores) &&
      matchesFilter(image) &&
      client.every((matches) => matches(image, imageRatings[image.path] || 0)),
  );
  let searchMatchingGroupIds: Set<string> | null = null;

  if (isGroupingActive) {
    const groupEditedFiles = appSettings?.groupEditedFiles ?? true;
    const groupingResult = buildImageGroups(processedList, groupingMode, groupEditedFiles);
    processedList = groupingResult.displayList;

    if (matches) {
      searchMatchingGroupIds = new Set<string>();
      for (const image of imageList) {
        if (image.group_id && matches.has(image.path)) searchMatchingGroupIds.add(image.group_id);
      }
    }
  }

  return !matches
    ? [...processedList]
    : processedList.filter((image: ImageFile) => {
        if (searchMatchingGroupIds && image.group_id && searchMatchingGroupIds.has(image.group_id)) return true;
        return matches.has(image.path);
      });
}

type SortState = Omit<FilterState, 'currentFolderPath' | 'activeAlbumId' | 'searchMatches' | 'pathFilter'> &
  Partial<Pick<FilterState, 'currentFolderPath' | 'activeAlbumId' | 'searchMatches' | 'pathFilter'>> & {
    sortCriteria: import('../types/library').SortCriteria;
    expandedStacks?: Set<string>;
    exifSortValues?: Record<string, ExifSortValues>;
  };
function computeGroupedLibrary(
  libraryState: SortState,
  settingsState: { appSettings?: ViewSettings },
  options: { includeBadges: boolean } = { includeBadges: true },
): GroupedLibrary {
  const { imageList, imageRatings, sortCriteria } = libraryState;
  const sortValues: Record<string, ExifSortValues> = libraryState.exifSortValues ?? NO_EXIF;
  const { appSettings } = settingsState;
  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const list = filterLibrary(
    { currentFolderPath: null, activeAlbumId: null, searchMatches: null, pathFilter: null, ...libraryState },
    appSettings,
  );
  const badges =
    groupingMode !== 'off' && options.includeBadges
      ? buildImageGroups(imageList, groupingMode, appSettings?.groupEditedFiles ?? true).badges
      : null;
  const reviewKind = reviewKindOf(libraryState.activeAlbumId ?? null);
  if (reviewKind) {
    const groups = shownGroups(useReviewStore.getState().groups[reviewKind], list);
    return { displayList: groups.flatMap(({ images }) => images), badges };
  }

  const getRatingSortValue = (image: ImageFile) =>
    image.flag === ImageFlag.Reject ? -1 : imageRatings[image.path] || 0;

  const { key, order } = sortCriteria;

  const getNumericSortValue = (image: ImageFile): number => {
    const values = sortValues[image.path];
    const exif = libraryState.exifByPath?.[image.path] ?? image.exif;
    switch (key) {
      case 'iso':
        return values?.[1] ?? (Number(exif?.PhotographicSensitivity ?? exif?.ISOSpeedRatings) || 0);
      case 'shutter_speed':
        return values?.[2] ?? parseShutter(exif?.ExposureTime);
      case 'aperture':
        return values?.[3] ?? parseAperture(exif?.FNumber);
      case 'focal_length':
        return values?.[4] ?? parseFocalLength(exif?.FocalLength);
      case 'rating':
        return getRatingSortValue(image);
      default:
        return 0;
    }
  };

  const names = new Map<ImageFile, string>();
  const values = new Map<ImageFile, number>();
  const dates = new Map<ImageFile, string>();
  const times = new Map<ImageFile, number | null>();
  for (const image of list) {
    if (NUMERIC_SORT_KEYS.has(key)) values.set(image, getNumericSortValue(image));
    if (key === 'date_taken' || key === 'folder_date') {
      const exif = libraryState.exifByPath?.[image.path] ?? image.exif;
      times.set(image, captureSortTime(exif, image.capture_time_override));
      dates.set(
        image,
        image.capture_time_override?.slice(0, 10) ??
          sortValues[image.path]?.[0] ??
          normalizeExifDate(exif?.DateTimeOriginal),
      );
    }
  }
  const nameOf = (image: ImageFile) => {
    let name = names.get(image);
    if (name === undefined) {
      const { path } = image;
      name = path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1) || path;
      names.set(image, name);
    }
    return name;
  };
  const compareNames = (a: ImageFile, b: ImageFile) => {
    const nameA = nameOf(a);
    const nameB = nameOf(b);
    return nameCollator.compare(nameA, nameB) || nameA.localeCompare(nameB);
  };

  const compareCapture = (a: ImageFile, b: ImageFile) => {
    const timeA = times.get(a) ?? null;
    const timeB = times.get(b) ?? null;
    if (timeA !== null && timeB !== null) return timeA - timeB || a.modified - b.modified;
    const dateA = dates.get(a) ?? '';
    const dateB = dates.get(b) ?? '';
    if (dateA !== dateB) return dateA < dateB ? -1 : 1;
    return a.modified - b.modified;
  };

  list.sort((a, b) => {
    const scores = libraryState.similaritySearch?.scores;
    if (scores) return (scores[b.path] ?? 0) - (scores[a.path] ?? 0) || compareNames(a, b);
    if (key === 'sharpness') {
      return (
        compareSharpness(
          libraryState.focusScores?.[a.path],
          libraryState.focusScores?.[b.path],
          order !== SortDirection.Ascending,
        ) || compareNames(a, b)
      );
    }
    let comparison: number;

    switch (key) {
      case 'date_taken':
        comparison = compareCapture(a, b);
        break;
      case 'folder_date':
        comparison = compareFolders(a.path, b.path) || compareCapture(a, b);
        break;
      case 'iso':
      case 'shutter_speed':
      case 'aperture':
      case 'focal_length':
      case 'rating':
        comparison = values.get(a)! - values.get(b)!;
        break;
      case 'date':
        comparison = a.modified - b.modified;
        break;
      case 'edited':
        comparison = a.is_edited === b.is_edited ? 0 : a.is_edited ? 1 : -1;
        break;
      default: {
        comparison = compareNames(a, b);
        break;
      }
    }

    if (comparison === 0 && key !== 'name') {
      return compareNames(a, b);
    }

    return order === SortDirection.Ascending ? comparison : -comparison;
  });

  return { displayList: collapseStacks(list, libraryState.expandedStacks ?? new Set(), imageList), badges };
}

export function computeSortedLibrary(
  libraryState: SortState,
  settingsState: { appSettings?: ViewSettings },
): ImageFile[] {
  return computeGroupedLibrary(libraryState, settingsState, { includeBadges: false }).displayList;
}

export function computeCurrentSortedLibrary(): ImageFile[] {
  const library = useLibraryStore.getState();
  const settings = useSettingsStore.getState().appSettings;
  return computeSortedLibrary(
    {
      ...library,
      sortCriteria: settledSort(library.sortCriteria, usePendingValues.getState().reading),
      focusScores: useFocusScoreStore.getState().scores,
    },
    { appSettings: { ...settings, grouping: selectSmartAlbumGrouping(library) ?? settings?.grouping } },
  );
}

export function useSortedLibrary() {
  const imageList = useLibraryStore((state) => state.imageList);
  const filterCriteria = useLibraryStore((state) => state.filterCriteria);
  const denoiseStatuses = useLibraryStore((state) => state.denoiseStatuses);
  const similaritySearch = useLibraryStore((state) => state.similaritySearch);
  const expandedStacks = useLibraryStore((state) => state.expandedStacks);
  const exifByPath = useLibraryStore((state) =>
    EXIF_SORT_KEYS.has(state.sortCriteria.key) ||
    state.searchCriteria.tags.some((tag) => ADVANCED_QUERY_REGEX.test(tag)) ||
    !!state.filterCriteria.dateMismatch
      ? state.exifByPath
      : undefined,
  );
  const focusScores = useFocusScoreStore((state) => state.scores);
  const albumGrouping = useLibraryStore(selectSmartAlbumGrouping);
  const imageRatings = useLibraryStore((state) => state.imageRatings);
  const searchCriteria = useLibraryStore((state) => state.searchCriteria);
  const searchMatches = useLibraryStore((state) => state.searchMatches);
  const pathFilter = useLibraryStore((state) => state.pathFilter);
  const chosenSort = useLibraryStore((state) => state.sortCriteria);
  const isReadingValues = usePendingValues((state) => state.reading);
  const sortCriteria = useMemo(() => settledSort(chosenSort, isReadingValues), [chosenSort, isReadingValues]);
  const currentFolderPath = useLibraryStore((state) => state.currentFolderPath);
  const activeAlbumId = useLibraryStore((state) => state.activeAlbumId);
  const reviewKind = reviewKindOf(activeAlbumId);
  const reviewGroups = useReviewStore((state) => (reviewKind ? state.groups[reviewKind] : null));
  const isViewLoading = useLibraryStore((state) => state.isViewLoading);
  const needsExif = useLibraryStore((state) => EXIF_SORT_KEYS.has(state.sortCriteria.key));
  const exifSortValues = useLibraryStore((state) => (needsExif ? state.exifSortValues : NO_EXIF));

  const settingsGrouping = useSettingsStore((state) => state.appSettings?.grouping);
  const grouping = albumGrouping ?? settingsGrouping;
  const groupEditedFiles = useSettingsStore((state) => state.appSettings?.groupEditedFiles ?? true);
  const libraryViewMode = useSettingsStore((state) => state.appSettings?.libraryViewMode);
  const dateMismatchFilter = !!filterCriteria.dateMismatch;
  // Shifts only change the date-mismatch filter; sorting keeps the camera clock.
  const folderCaptureTimeShiftMinutes = useSettingsStore((state) =>
    dateMismatchFilter ? state.appSettings?.folderCaptureTimeShiftMinutes : undefined,
  );
  const folderDateWindows = useFolderDateStore((state) => (dateMismatchFilter ? state.windows : NO_WINDOWS));
  const viewSettings = useMemo(
    () => ({ grouping, groupEditedFiles, libraryViewMode, folderCaptureTimeShiftMinutes }),
    [grouping, groupEditedFiles, libraryViewMode, folderCaptureTimeShiftMinutes],
  );

  const groupingMode: GroupingMode = grouping ?? 'off';
  const searchQuery = serverQuery(searchCriteria);

  useEffect(() => {
    refreshLibrarySearch();
  }, [searchQuery, currentFolderPath, activeAlbumId, libraryViewMode, isViewLoading, imageList, imageRatings]);

  useEffect(() => () => scheduleLibrarySearch.cancel(), []);

  useEffect(() => {
    if (needsExif) void loadSortValues(imageList.map((image) => image.path));
  }, [needsExif, imageList]);

  const displayList = useMemo(() => {
    return computeGroupedLibrary(
      {
        imageList,
        imageRatings,
        searchCriteria,
        searchMatches,
        pathFilter,
        filterCriteria,
        denoiseStatuses,
        similaritySearch,
        expandedStacks,
        exifByPath,
        folderDateWindows,
        focusScores,
        currentFolderPath,
        activeAlbumId,
        sortCriteria,
        exifSortValues,
      },
      { appSettings: viewSettings },
      { includeBadges: false },
    ).displayList;
  }, [
    imageList,
    sortCriteria,
    imageRatings,
    searchCriteria,
    searchMatches,
    pathFilter,
    filterCriteria,
    denoiseStatuses,
    similaritySearch,
    expandedStacks,
    exifByPath,
    folderDateWindows,
    focusScores,
    currentFolderPath,
    activeAlbumId,
    reviewGroups,
    viewSettings,
    exifSortValues,
  ]);

  const groups = useMemo(
    () => (groupingMode !== 'off' ? buildImageGroups(imageList, groupingMode, groupEditedFiles) : null),
    [imageList, groupingMode, groupEditedFiles],
  );
  const badges = groups?.badges ?? null;
  const total = useMemo(() => {
    const list = groups ? groups.displayList : imageList;
    if (!reviewKind) return list.length;
    return shownGroups(reviewGroups, list).reduce((sum, { images }) => sum + images.length, 0);
  }, [groups, imageList, reviewKind, reviewGroups]);

  return useMemo(() => ({ displayList, badges, total }), [displayList, badges, total]);
}
