import { captureSortTime, type FolderDateWindow } from '../utils/captureTime';
import { isDateMismatch, useFolderDateStore } from '../utils/folderDates';
import { useMemo } from 'react';
import { SimilaritySearch, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import {
  RawStatus,
  EditedStatus,
  FlagStatus,
  ImageFlag,
  SortDirection,
  ImageFile,
  RatingOperator,
} from '../types/library';
import { GroupingMode } from '../types/settings';
import { buildImageGroups, GroupBadgeInfo, GroupId } from '../utils/imageGrouping';
import { collapseStacks } from '../utils/photoStacks';
import { useFocusScoreStore } from '../store/useFocusScoreStore';
import { getGroupingMode, useGroupingMode } from '../utils/groupingMode';
import {
  type FocusScores,
  compareSharpness,
  matchesSharpnessFilter,
  sharpnessFilterActive,
} from '../utils/focusScores';

export const ADVANCED_QUERY_REGEX =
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

const nameCollator = new Intl.Collator(undefined, { numeric: true });

// Folder tree order: compare folder names level by level, so a folder comes
// right before its sub-folders and "2024-02" sorts before "2024-10".
export const compareFolders = (pathA: string, pathB: string): number => {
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
const EXIF_QUERY_FIELDS = new Set([
  'iso',
  'aperture',
  'f',
  'shutter',
  's',
  'focal',
  'mm',
  'camera',
  'make',
  'model',
  'lens',
]);
const NO_EXIF: Record<string, Record<string, string>> = {};
const NO_WINDOWS: Record<string, FolderDateWindow | null> = {};
const NO_FOCUS_SCORES: FocusScores = {};

function usesExif(sortCriteria: { key: string }, searchCriteria: { tags: string[] }): boolean {
  if (EXIF_SORT_KEYS.has(sortCriteria.key)) return true;
  return searchCriteria.tags.some((tag) => {
    const match = tag.match(ADVANCED_QUERY_REGEX);
    return !!match && EXIF_QUERY_FIELDS.has(match[1].toLowerCase());
  });
}

export const colorLabelOf = (tags: Array<string> | null | undefined) =>
  tags?.find((tag) => tag.startsWith('color:'))?.substring(6);

export const matchesRatingFilter = (rating: number, filter: number, operator: RatingOperator = 'gte') => {
  if (filter === -1) return rating === 0;
  if (filter <= 0) return true;
  if (operator === 'eq') return rating === filter;
  if (operator === 'lte') return rating <= filter;
  return rating >= filter;
};

export const matchesFlagFilter = (flag: ImageFlag | null, status: FlagStatus | undefined) => {
  if (status === FlagStatus.Picked) return flag === ImageFlag.Pick;
  if (status === FlagStatus.Unflagged) return !flag;
  if (status === FlagStatus.ExcludeRejected) return flag !== ImageFlag.Reject;
  if (status === FlagStatus.Rejected) return flag === ImageFlag.Reject;
  return true;
};

export const matchesColorFilter = (tags: Array<string> | null | undefined, colors: Array<string> | undefined) => {
  if (!colors || colors.length === 0) return true;
  const color = colorLabelOf(tags);
  return color ? colors.includes(color) : colors.includes('none');
};

export interface GroupedLibrary {
  displayList: ImageFile[];
  matchingPhotoCount: number;
  badges: Map<GroupId, GroupBadgeInfo> | null;
}

type ParsedTag =
  | { type: 'normal'; value: string; raw: string }
  | { type: 'query'; field: string; operator: string; value: string; raw: string };

interface SearchCriteria {
  tags: string[];
  text: string;
  mode: 'AND' | 'OR';
}

type LibrarySortState = Pick<
  ReturnType<typeof useLibraryStore.getState>,
  'imageList' | 'imageRatings' | 'filterCriteria' | 'sortCriteria'
> & {
  similaritySearch?: SimilaritySearch | null;
  searchCriteria: SearchCriteria;
  denoiseStatuses?: Record<string, { marked: boolean; denoised: boolean }>;
  expandedStacks?: Set<string>;
  exifByPath?: Record<string, Record<string, string>>;
  folderDateWindows?: Record<string, FolderDateWindow | null>;
  focusScores?: FocusScores;
};

type SettingsSortState = {
  appSettings: {
    grouping?: GroupingMode;
    groupEditedFiles?: boolean;
    folderCaptureTimeShiftMinutes?: Record<string, number>;
  } | null;
};

function computeGroupedLibrary(
  libraryState: LibrarySortState,
  settingsState: SettingsSortState,
  options: { includeBadges: boolean } = { includeBadges: true },
): GroupedLibrary {
  const { imageList, imageRatings, filterCriteria, searchCriteria, sortCriteria } = libraryState;
  const exifByPath: Record<string, Record<string, string>> = libraryState.exifByPath ?? NO_EXIF;
  const focusScores = libraryState.focusScores ?? NO_FOCUS_SCORES;
  const { appSettings } = settingsState;

  const groupingMode: GroupingMode = appSettings?.grouping ?? 'off';
  const isGroupingActive = groupingMode !== 'off';
  const captureShifts = appSettings?.folderCaptureTimeShiftMinutes;
  // Callers that pass the raw library state (navigation, undo) read the loaded windows directly.
  const folderDateWindows = libraryState.folderDateWindows ?? useFolderDateStore.getState().windows;

  const matchesFilter = (image: ImageFile): boolean => {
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

    return matchesColorFilter(image.tags, filterCriteria.colors);
  };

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
        imgStr = (image.tags || []).find((t: string) => t.startsWith('color:'))?.substring(6) || '';
      }

      return operator === '=' || operator === ':' ? imgStr.includes(value) : false;
    }
  };

  const similarityScores = libraryState.similaritySearch?.scores ?? null;
  const isSearchActive = parsedTags.length > 0 || lowerCaseSearchText !== '' || similarityScores !== null;

  const matchesSearch = (image: ImageFile): boolean => {
    if (!isSearchActive) return true;
    if (similarityScores && similarityScores[image.path] === undefined) return false;

    const lowerCaseImageTags = (image.tags || []).map((t) => t.toLowerCase().replace('user:', ''));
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

  let processedList = imageList.filter((image: ImageFile) => matchesFilter(image));
  let searchMatchingGroupIds: Set<string> | null = null;

  if (isGroupingActive) {
    const groupEditedFiles = appSettings?.groupEditedFiles ?? true;
    const groupingResult = buildImageGroups(processedList, groupingMode, groupEditedFiles);
    processedList = groupingResult.displayList;

    if (isSearchActive) {
      searchMatchingGroupIds = new Set<string>();
      for (const image of imageList) {
        if (!image.group_id) continue;
        if (matchesSearch(image)) {
          searchMatchingGroupIds.add(image.group_id);
        }
      }
    }
  }

  const filteredBySearch = !isSearchActive
    ? processedList
    : processedList.filter((image: ImageFile) => {
        if (searchMatchingGroupIds && image.group_id && searchMatchingGroupIds.has(image.group_id)) return true;
        return matchesSearch(image);
      });

  const list = [...filteredBySearch];

  const getRatingSortValue = (image: ImageFile) =>
    image.flag === ImageFlag.Reject ? -1 : imageRatings[image.path] || 0;

  const { key, order } = sortCriteria;

  const getNumericSortValue = (image: ImageFile): number => {
    const exif = exifByPath[image.path] ?? image.exif;
    switch (key) {
      case 'iso':
        return parseInt(exif?.PhotographicSensitivity || exif?.ISOSpeedRatings || '0', 10) || 0;
      case 'shutter_speed':
        return parseShutter(exif?.ExposureTime);
      case 'aperture':
        return parseAperture(exif?.FNumber);
      case 'focal_length':
        return parseFocalLength(exif?.FocalLength);
      case 'rating':
        return getRatingSortValue(image);
      default:
        return 0;
    }
  };

  const names = new Map<ImageFile, string>();
  const values = new Map<ImageFile, number>();
  const dates = new Map<ImageFile, string>();
  for (const image of list) {
    names.set(image, image.path.split(/[\\/]/).pop() || image.path);
    values.set(image, getNumericSortValue(image));
    if (key === 'date_taken' || key === 'folder_date')
      dates.set(
        image,
        image.capture_time_override?.slice(0, 10) ?? normalizeExifDate(exifByPath[image.path]?.DateTimeOriginal),
      );
  }
  const compareNames = (a: ImageFile, b: ImageFile) => {
    const nameA = names.get(a)!;
    const nameB = names.get(b)!;
    return nameCollator.compare(nameA, nameB) || nameA.localeCompare(nameB);
  };

  const compareCapture = (a: ImageFile, b: ImageFile) => {
    const exifA = exifByPath[a.path] ?? a.exif;
    const exifB = exifByPath[b.path] ?? b.exif;
    const dateA = dates.get(a)!;
    const dateB = dates.get(b)!;
    const timeA = captureSortTime(exifA, a.capture_time_override);
    const timeB = captureSortTime(exifB, b.capture_time_override);
    if (timeA !== null && timeB !== null) return timeA - timeB || a.modified - b.modified;
    if (timeA === null && timeB !== null) return dateA ? 1 : -1;
    if (timeB === null && timeA !== null) return dateB ? -1 : 1;
    if (dateA !== dateB) return dateA < dateB ? -1 : 1;
    return a.modified - b.modified;
  };

  list.sort((a, b) => {
    if (similarityScores) {
      // Best match first, whatever the sort setting; ties keep name order.
      return (similarityScores[b.path] ?? 0) - (similarityScores[a.path] ?? 0) || compareNames(a, b);
    }
    if (key === 'sharpness') {
      // Unscored photos stay last whichever way the sort runs.
      return (
        compareSharpness(focusScores[a.path], focusScores[b.path], order !== SortDirection.Ascending) ||
        compareNames(a, b)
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

  const badges =
    isGroupingActive && options.includeBadges
      ? buildImageGroups(imageList, groupingMode, appSettings?.groupEditedFiles ?? true).badges
      : null;

  return {
    displayList: collapseStacks(list, libraryState.expandedStacks ?? new Set(), imageList),
    badges,
    matchingPhotoCount: imageList.filter((image) => matchesFilter(image) && matchesSearch(image)).length,
  };
}

export function computeSortedLibrary(libraryState: LibrarySortState, settingsState: SettingsSortState): ImageFile[] {
  return computeGroupedLibrary(libraryState, settingsState, { includeBadges: false }).displayList;
}

export function computeCurrentSortedLibrary(): ImageFile[] {
  const { appSettings } = useSettingsStore.getState();
  return computeSortedLibrary(useLibraryStore.getState(), {
    appSettings: { ...appSettings, grouping: getGroupingMode() },
  });
}

export function useSortedLibrary() {
  const expandedStacks = useLibraryStore((state) => state.expandedStacks);
  const imageList = useLibraryStore((state) => state.imageList);
  const imageRatings = useLibraryStore((state) => state.imageRatings);
  const denoiseStatuses = useLibraryStore((state) => state.denoiseStatuses);
  const filterCriteria = useLibraryStore((state) => state.filterCriteria);
  const searchCriteria = useLibraryStore((state) => state.searchCriteria);
  const sortCriteria = useLibraryStore((state) => state.sortCriteria);
  const similaritySearch = useLibraryStore((state) => state.similaritySearch);
  const needsExif = useLibraryStore(
    (state) => usesExif(state.sortCriteria, state.searchCriteria) || !!state.filterCriteria.dateMismatch,
  );
  const exifByPath = useLibraryStore((state) => (needsExif ? state.exifByPath : NO_EXIF));
  const needsFocusScores = useLibraryStore(
    (state) => state.sortCriteria.key === 'sharpness' || sharpnessFilterActive(state.filterCriteria),
  );
  const focusScores = useFocusScoreStore((state) => (needsFocusScores ? state.scores : NO_FOCUS_SCORES));

  const groupingMode = useGroupingMode();
  const groupEditedFiles = useSettingsStore((state) => state.appSettings?.groupEditedFiles ?? true);
  const dateMismatchFilter = !!filterCriteria.dateMismatch;
  // Shifts only change the date-mismatch filter; sorting keeps the camera clock.
  const folderCaptureTimeShiftMinutes = useSettingsStore((state) =>
    dateMismatchFilter ? state.appSettings?.folderCaptureTimeShiftMinutes : undefined,
  );
  const folderDateWindows = useFolderDateStore((state) => (dateMismatchFilter ? state.windows : NO_WINDOWS));

  const grouped = useMemo(() => {
    return computeGroupedLibrary(
      {
        imageList,
        imageRatings,
        filterCriteria,
        searchCriteria,
        sortCriteria,
        similaritySearch,
        denoiseStatuses,
        expandedStacks,
        exifByPath,
        folderDateWindows,
        focusScores,
      },
      { appSettings: { grouping: groupingMode, groupEditedFiles, folderCaptureTimeShiftMinutes } },
      { includeBadges: false },
    );
  }, [
    expandedStacks,
    imageList,
    sortCriteria,
    imageRatings,
    filterCriteria,
    searchCriteria,
    similaritySearch,
    groupingMode,
    groupEditedFiles,
    folderCaptureTimeShiftMinutes,
    denoiseStatuses,
    exifByPath,
    folderDateWindows,
    focusScores,
  ]);

  const badges = useMemo(
    () => (groupingMode !== 'off' ? buildImageGroups(imageList, groupingMode, groupEditedFiles).badges : null),
    [imageList, groupingMode, groupEditedFiles],
  );

  return useMemo(
    () => ({ displayList: grouped.displayList, matchingPhotoCount: grouped.matchingPhotoCount, badges }),
    [grouped, badges],
  );
}
