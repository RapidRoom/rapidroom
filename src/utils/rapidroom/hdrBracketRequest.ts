import { create } from 'zustand';
import { computeCurrentSortedLibrary } from '../../hooks/useSortedLibrary';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import { getGroupingMode } from '../groupingMode';
import { expandGroupedPaths } from '../imageGrouping';
import { guardOfflineCommand } from '../offlinePolicy';
import { expandStackPaths, stackBadgeInfo } from '../photoStacks';

/** The photos that the window looks for brackets in. Null while it is closed. */
export const useHdrBracketRequest = create<{ photos: ImageFile[] | null }>(() => ({ photos: null }));

export const closeHdrBrackets = () => useHdrBracketRequest.setState({ photos: null });

/** The selected photos, or all that are shown while fewer than two are selected. */
export const openHdrBrackets = (selection: string[]) => {
  if (!guardOfflineCommand(Invokes.MergeHdrInBackground)) return;
  const { expandedStacks, imageList } = useLibraryStore.getState();
  const chosen = selection.length > 1 ? selection : computeCurrentSortedLibrary().map(({ path }) => path);
  // A collapsed stack and a RAW+JPEG pair show one photo for all of theirs.
  const collapsed = chosen.filter((path) => {
    const key = stackBadgeInfo(imageList, path)?.key;
    return key !== undefined && !expandedStacks.has(key);
  });
  const paths = new Set([
    ...expandGroupedPaths(imageList, chosen, getGroupingMode()),
    ...expandStackPaths(imageList, collapsed),
  ]);
  const photos = imageList.filter(
    (image) =>
      paths.has(image.path) &&
      !image.is_virtual_copy &&
      !image.is_cloud_placeholder &&
      !image.is_video &&
      !image.is_video_project,
  );
  useHdrBracketRequest.setState({ photos });
};
