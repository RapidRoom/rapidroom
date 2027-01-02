import { shownCullingPanes } from '../../hooks/useLibraryActions';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';

/**
 * For a delete of the photo with the frame in Culling (#1371), called before its files go. The result is called once
 * the list is new: the other selected photos stay selected, and the one that takes its place gets the frame. It
 * answers false when nothing is selected any more.
 */
export const holdComparison = (files: string[]) => {
  const place = Math.max(shownCullingPanes()?.indexOf(files[0]) ?? 0, 0);
  return (isGone: (path: string) => boolean) => {
    const { imageList, libraryActivePath, multiSelectedPaths, setLibrary } = useLibraryStore.getState();
    const listed = new Set(imageList.map((image) => image.path));
    const isLeft = (path: string) => listed.has(path) && !isGone(path);
    const selection = multiSelectedPaths.filter(isLeft);
    // The trash refused one file of the pair, or only the RAW was to go: the photo is still there.
    const half = files.find(isLeft);
    if (half && !files.some((path) => selection.includes(path))) selection.push(half);
    if (selection.length === 0) return false;

    // The user chose another photo meanwhile.
    if (libraryActivePath && libraryActivePath !== files[0] && isLeft(libraryActivePath)) {
      setLibrary({ multiSelectedPaths: selection });
      return true;
    }
    const shown = (shownCullingPanes() ?? []).filter((path) => selection.includes(path));
    const next = half ?? shown[Math.min(place, shown.length - 1)] ?? selection[0];
    setLibrary({ multiSelectedPaths: selection, libraryActivePath: next, selectionAnchorPath: next });
    useUIStore.getState().imageSelectHandler?.(next, false);
    return true;
  };
};
