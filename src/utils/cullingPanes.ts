import { computeCurrentSortedLibrary } from '../hooks/useSortedLibrary';
import { getPendingLibraryVisibleOrder } from './libraryMetadataWrites';

const CULLING_PANE_LIMIT = 6;

export const cullingPanePaths = (selectedPaths: string[]) => selectedPaths.slice(-CULLING_PANE_LIMIT);

// Its new rating took it out of the filter, and the next photo becomes active once that is saved.
const isLeavingFilter = (path: string) =>
  !!getPendingLibraryVisibleOrder()?.some((image) => image.path === path) &&
  !computeCurrentSortedLibrary().some((image) => image.path === path);

/** The shown photo that the keys act on: the active one, or the first when the active one is not shown. */
export const activeCullingPane = (shownPaths: string[], activePath: string | null) =>
  activePath && (shownPaths.includes(activePath) || isLeavingFilter(activePath)) ? activePath : (shownPaths[0] ?? null);
