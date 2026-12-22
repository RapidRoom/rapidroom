import { create } from 'zustand';
import {
  ExifSortValues,
  FilterCriteria,
  RawStatus,
  ImageFile,
  RatingOperator,
  SortCriteria,
  SortDirection,
  Album,
  AlbumItem,
  SearchCriteria,
  FolderNode,
  ColumnWidths,
  OfflineFolder,
} from '../types/library';
import type { GroupingMode } from '../types/settings';
import { Adjustments, INITIAL_ADJUSTMENTS } from '../utils/adjustments';

interface NavHistoryItem {
  type: 'folder' | 'album';
  path: string;
  albumName?: string;
  images?: string[];
  scrollTop?: number;
}

/** Results of a CLIP text search or "Find similar", ranked by the backend. */
export interface SimilaritySearch {
  kind: 'text' | 'image';
  /** The search text, or the path of the photo the others are compared with. */
  query: string;
  scores: Record<string, number>;
  indexed: number;
  total: number;
  /** Text search: even the best photo is a poor match, so the results are only the nearest. */
  weak: boolean;
}

interface LibraryGridLayout {
  rows: Array<{ type: string; images?: ImageFile[]; justifiedWidths?: number[] }>;
  itemWidth: number;
  gap: number;
}

export type { SearchCriteria } from '../types/library';

export interface SearchMatches {
  query: string;
  scope: string;
  paths: Set<string> | null;
}

interface LibraryState {
  expandedStacks: Set<string>;
  stackPreviewOpen: boolean;
  applyMetadataToStack: boolean;
  stackMergedResults: boolean;
  // Paths & Trees
  rootPaths: string[];
  cardBrowseRoot: string | null;
  currentFolderPath: string | null;
  offlineFolder: OfflineFolder | null;
  expandedFolders: Set<string>;
  folderTrees: FolderNode[];
  pinnedFolderTrees: FolderNode[];

  // Albums
  albumTree: AlbumItem[];
  activeAlbumId: string | null;
  smartAlbumError: 'folderUnavailable' | 'unsupportedVersion' | null;
  smartAlbumGrouping: GroupingMode | null;
  expandedAlbumGroups: Set<string>;

  // Images & Selection
  imageList: Array<ImageFile>;
  denoiseStatuses: Record<string, { marked: boolean; denoised: boolean }>;
  imageRatings: Record<string, number>;
  exifByPath: Record<string, Record<string, string>>;
  exifSortValues: Record<string, ExifSortValues>;
  multiSelectedPaths: Array<string>;
  cullingPanePaths: string[] | null;
  selectionAnchorPath: string | null;
  libraryActivePath: string | null;
  libraryActiveAdjustments: Adjustments;

  // Sorting & Filtering
  filterCriteria: FilterCriteria;
  sortCriteria: SortCriteria;
  searchCriteria: SearchCriteria;
  similaritySearch: SimilaritySearch | null;
  ratingOperator: RatingOperator;
  searchMatches: SearchMatches | null;
  pathFilter: Set<string> | null;

  // UI State specific to the Library View
  isTreeLoading: boolean;
  isViewLoading: boolean;
  libraryScrollTop: number;
  listColumnWidths: ColumnWidths;
  libraryGridLayout: LibraryGridLayout | null;
  libraryGridRows: Array<Array<{ path: string; center: number }>>;

  // Navigation History
  navHistory: NavHistoryItem[];
  navIndex: number;

  // Actions
  setLibrary: (updater: Partial<LibraryState> | ((state: LibraryState) => Partial<LibraryState>)) => void;
  clearSelection: () => void;
  setFilterCriteria: (criteria: Partial<FilterCriteria> | ((prev: FilterCriteria) => FilterCriteria)) => void;
  setSearchCriteria: (criteria: Partial<SearchCriteria> | ((prev: SearchCriteria) => SearchCriteria)) => void;
  setSortCriteria: (criteria: Partial<SortCriteria> | ((prev: SortCriteria) => SortCriteria)) => void;
  pushNavHistory: (item: NavHistoryItem) => void;
  moveNavHistory: (index: number) => void;
}

const withCurrentScroll = (state: LibraryState) =>
  state.navHistory.map((item, i) => (i === state.navIndex ? { ...item, scrollTop: state.libraryScrollTop } : item));

export const useLibraryStore = create<LibraryState>((set) => ({
  expandedStacks: new Set<string>(),
  stackPreviewOpen: false,
  applyMetadataToStack: false,
  stackMergedResults: false,
  rootPaths: [],
  cardBrowseRoot: null,
  currentFolderPath: null,
  offlineFolder: null,
  expandedFolders: new Set<string>(),
  folderTrees: [],
  pinnedFolderTrees: [],

  albumTree: [],
  activeAlbumId: null,
  smartAlbumError: null,
  smartAlbumGrouping: null,
  expandedAlbumGroups: new Set<string>(),

  imageList: [],
  denoiseStatuses: {},
  imageRatings: {},
  exifByPath: {},
  exifSortValues: {},
  multiSelectedPaths: [],
  cullingPanePaths: null,
  selectionAnchorPath: null,
  libraryActivePath: null,
  libraryActiveAdjustments: INITIAL_ADJUSTMENTS,

  sortCriteria: { key: 'name', order: SortDirection.Ascending },
  filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
  searchCriteria: { tags: [], text: '', mode: 'OR' },
  ratingOperator: 'gte',
  searchMatches: null,
  pathFilter: null,
  similaritySearch: null,

  isTreeLoading: false,
  isViewLoading: false,
  libraryScrollTop: 0,
  libraryGridLayout: null,
  libraryGridRows: [],
  listColumnWidths: {
    thumbnail: 4,
    name: 20,
    date: 15,
    rating: 8,
    color: 8,
    shutter: 10,
    aperture: 10,
    iso: 10,
    focal: 15,
  },

  navHistory: [],
  navIndex: -1,

  setLibrary: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),

  clearSelection: () => set({ multiSelectedPaths: [], libraryActivePath: null }),

  setFilterCriteria: (criteria) =>
    set((state) => ({
      filterCriteria:
        typeof criteria === 'function' ? criteria(state.filterCriteria) : { ...state.filterCriteria, ...criteria },
    })),
  setSearchCriteria: (criteria) =>
    set((state) => ({
      searchCriteria:
        typeof criteria === 'function' ? criteria(state.searchCriteria) : { ...state.searchCriteria, ...criteria },
    })),

  setSortCriteria: (criteria) =>
    set((state) => ({
      sortCriteria:
        typeof criteria === 'function' ? criteria(state.sortCriteria) : { ...state.sortCriteria, ...criteria },
    })),

  pushNavHistory: (item) =>
    set((state) => {
      const current = state.navHistory[state.navIndex];
      if (current && current.path === item.path && current.type === item.type) return state;

      const newHistory = withCurrentScroll(state).slice(0, state.navIndex + 1);
      newHistory.push(item);
      return { navHistory: newHistory, navIndex: newHistory.length - 1 };
    }),

  moveNavHistory: (index) => set((state) => ({ navHistory: withCurrentScroll(state), navIndex: index })),
}));

export const findAlbumItem = (items: Array<AlbumItem>, id: string): AlbumItem | null => {
  for (const item of items) {
    if (item.id === id) return item;
    if (item.type === 'group') {
      const found = findAlbumItem(item.children, id);
      if (found) return found;
    }
  }
  return null;
};

export const selectActiveSmartAlbum = (state: LibraryState) => {
  const item = state.activeAlbumId ? findAlbumItem(state.albumTree, state.activeAlbumId) : null;
  return item?.type === 'smart' ? item : null;
};

export const selectSmartAlbumGrouping = (state: LibraryState): GroupingMode | null =>
  selectActiveSmartAlbum(state) ? state.smartAlbumGrouping : null;

export const findAlbum = (items: Array<AlbumItem>, id: string): Album | null => {
  const item = findAlbumItem(items, id);
  return item?.type === 'album' ? item : null;
};

export const selectionWith = (path: string) => {
  const { multiSelectedPaths } = useLibraryStore.getState();
  return multiSelectedPaths.includes(path) ? multiSelectedPaths : [path];
};

// Similarity results belong to the folder or album they were computed for.
useLibraryStore.subscribe((state, prev) => {
  if (
    state.similaritySearch &&
    (state.currentFolderPath !== prev.currentFolderPath || state.activeAlbumId !== prev.activeAlbumId)
  ) {
    useLibraryStore.setState({ similaritySearch: null });
  }
});
