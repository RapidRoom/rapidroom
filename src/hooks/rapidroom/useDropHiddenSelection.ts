import { useEffect } from 'react';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import type { ImageFile } from '../../types/library';
import { expandShownGroups } from '../../utils/groupingMode';
import { afterPendingLibraryMetadataWrites, getPendingLibraryVisibleOrder } from '../../utils/libraryMetadataWrites';
import { clearLibrarySelection } from '../useLibraryActions';
import { computeCurrentSortedLibrary } from '../useSortedLibrary';

const dropHidden = (shown: readonly ImageFile[]) => {
  const { imageList, multiSelectedPaths, libraryActivePath, setLibrary } = useLibraryStore.getState();
  if (multiSelectedPaths.length === 0 && !libraryActivePath) return;
  const shownPaths = new Set(shown.map((image) => image.path));
  if (multiSelectedPaths.every((path) => shownPaths.has(path)) && shownPaths.has(libraryActivePath ?? '')) return;

  // A new copy can be selected before the list has it.
  const hidden = new Set(imageList.map((image) => image.path).filter((path) => !shownPaths.has(path)));
  const isHidden = (path: string) => hidden.has(path);
  const isActiveHidden = !!libraryActivePath && isHidden(libraryActivePath);
  if (!isActiveHidden && !multiSelectedPaths.some(isHidden)) return;
  // The half of a pair that was open in the editor: its pair is on screen.
  if (
    libraryActivePath &&
    multiSelectedPaths.every((path) => path === libraryActivePath) &&
    expandShownGroups(imageList, [libraryActivePath]).some((path) => shownPaths.has(path))
  )
    return;

  const selection = multiSelectedPaths.filter((path) => !isHidden(path));
  if (selection.length === 0) {
    clearLibrarySelection();
    return;
  }
  setLibrary({ multiSelectedPaths: selection });
  if (isActiveHidden) {
    const nextPath = selection[selection.length - 1];
    setLibrary({ libraryActivePath: nextPath });
    useUIStore.getState().imageSelectHandler?.(nextPath, false);
  }
};

/** Takes photos that the library no longer shows out of the selection, so that no action reaches them unseen. */
export function useDropHiddenSelection(shown: ImageFile[], isSettled: boolean) {
  const isLibraryShown = useUIStore((state) => state.activeView === 'library');
  const multiSelectedPaths = useLibraryStore((state) => state.multiSelectedPaths);
  const activePath = useLibraryStore((state) => state.libraryActivePath);

  useEffect(() => {
    if (!isLibraryShown || !isSettled) return;
    let isCurrent = true;
    // A rating, flag or label that hides its photo moves on to the next one once it is saved. That goes first.
    if (getPendingLibraryVisibleOrder()) {
      afterPendingLibraryMetadataWrites(() =>
        queueMicrotask(() => {
          if (isCurrent) dropHidden(computeCurrentSortedLibrary());
        }),
      );
    } else dropHidden(shown);
    return () => {
      isCurrent = false;
    };
  }, [isLibraryShown, isSettled, shown, multiSelectedPaths, activePath]);
}
