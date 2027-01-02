import { useEffect, useMemo, useRef } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { reviewKindOf } from '../../store/useReviewStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { EditedStatus, type ImageFile } from '../../types/library';
import { getGroupingMode, useGroupingMode } from '../../utils/groupingMode';
import { findImage } from '../../utils/imageFlags';
import { canBeGrouped } from '../../utils/imageGrouping';
import { compilePills } from '../../utils/libraryFilter';
import { afterPendingLibraryMetadataWrites, getPendingLibraryVisibleOrder } from '../../utils/libraryMetadataWrites';
import { isStackedPhoto, stackKey } from '../../utils/photoStacks';
import { editorPhotoPath } from '../../utils/rapidroom/failedPhoto';
import { isPhotoPanelShown } from '../../utils/rapidroom/libraryViewHistory';
import { clearLibrarySelection } from '../useLibraryActions';
import { computeCurrentSortedLibrary } from '../useSortedLibrary';

/** For a hidden photo: the other half of its pair, or the cover of its closed stack, if that is shown. */
const standInsFrom = (shown: ImageFile[]) => {
  const { activeAlbumId, expandedStacks } = useLibraryStore.getState();
  const groupEditedFiles = useSettingsStore.getState().appSettings?.groupEditedFiles ?? true;
  const isPairing = getGroupingMode() !== 'off';
  const keyOf = (image: ImageFile) => {
    if (isPairing && canBeGrouped(image, groupEditedFiles)) return `pair ${image.group_id}`;
    // The results of Duplicates and Culling show stacks open.
    if (!isStackedPhoto(image) || reviewKindOf(activeAlbumId)) return null;
    return expandedStacks.has(stackKey(image)) ? null : `stack ${stackKey(image)}`;
  };
  const shownByKey = new Map(shown.map((image) => [keyOf(image), image.path]));
  return (image: ImageFile | undefined) => {
    const key = image && keyOf(image);
    return key ? shownByKey.get(key) : undefined;
  };
};

const hidesEdited = () => {
  const { filterCriteria, searchCriteria } = useLibraryStore.getState();
  return (
    filterCriteria.editedStatus === EditedStatus.UneditedOnly ||
    compilePills(searchCriteria.tags).infos.some(({ conditions }) => conditions.some(({ field }) => field === 'edited'))
  );
};

const dropHidden = (shown: ImageFile[], isNewView: boolean, isNewFilter: boolean) => {
  const { imageList, multiSelectedPaths, libraryActivePath, setLibrary } = useLibraryStore.getState();
  const isEditor = useUIStore.getState().activeView === 'editor';
  const open = isEditor ? editorPhotoPath() : isPhotoPanelShown() && useEditorStore.getState().selectedImage?.path;
  if (isEditor && !open) return;
  // A new copy can be selected before the list has it.
  const isHidden = (path: string) => !findImage(shown, path) && !!findImage(imageList, path);
  const active = isEditor ? null : libraryActivePath;
  if (!multiSelectedPaths.some(isHidden) && !(active && isHidden(active))) return;

  const isSynced = !!useSettingsStore.getState().appSettings?.copyPasteSettings?.autoSync;
  // With a filter for unedited photos, the first slider step hides the photo: the next one must still reach it.
  const mayBeInWork = !isNewView && !isNewFilter && !!open && (isEditor || open === libraryActivePath) && hidesEdited();
  const stays = (path: string) =>
    !isHidden(path) ||
    (isEditor && path === open) ||
    (mayBeInWork && (path === open || isSynced) && !!findImage(imageList, path)?.is_edited);
  const standInOf = standInsFrom(shown);
  const shownFor = (path: string) => (stays(path) ? path : standInOf(findImage(imageList, path)));

  // The half of a pair that was open in the editor: its pair is on screen.
  const isPairHalf = !!active && !findImage(imageList, active)?.stack && !!shownFor(active);
  if (isPairHalf && !isNewFilter && multiSelectedPaths.every((path) => path === active)) return;

  const selection = [...new Set(multiSelectedPaths.map(shownFor))].filter((path) => path !== undefined);
  const nextActive = active && (shownFor(active) ?? selection.at(-1) ?? null);
  const isSame =
    selection.length === multiSelectedPaths.length && selection.every((path, i) => path === multiSelectedPaths[i]);
  if (isSame && nextActive === active) return;
  if (isEditor) {
    setLibrary({ multiSelectedPaths: selection });
    return;
  }
  if (selection.length === 0) {
    clearLibrarySelection();
    return;
  }
  setLibrary({ multiSelectedPaths: selection, libraryActivePath: nextActive });
  if (nextActive && nextActive !== active) useUIStore.getState().imageSelectHandler?.(nextActive, false);
};

/**
 * Takes photos that the library or the filmstrip no longer shows out of the selection, so that no action
 * reaches them unseen. The photo that is open in the Editor stays.
 */
export function useDropHiddenSelection(shown: ImageFile[], isSettled: boolean) {
  const view = useUIStore((state) => state.activeView);
  const multiSelectedPaths = useLibraryStore((state) => state.multiSelectedPaths);
  const activePath = useLibraryStore((state) => state.libraryActivePath);
  const filterCriteria = useLibraryStore((state) => state.filterCriteria);
  const searchCriteria = useLibraryStore((state) => state.searchCriteria);
  const pathFilter = useLibraryStore((state) => state.pathFilter);
  const similaritySearch = useLibraryStore((state) => state.similaritySearch);
  const groupEditedFiles = useSettingsStore((state) => state.appSettings?.groupEditedFiles ?? true);
  const grouping = useGroupingMode();
  const filter = useMemo(
    () => ({ filterCriteria, searchCriteria, pathFilter, similaritySearch, groupEditedFiles, grouping }),
    [filterCriteria, searchCriteria, pathFilter, similaritySearch, groupEditedFiles, grouping],
  );
  const last = useRef<{ view: string; filter: unknown } | null>(null);

  useEffect(() => {
    if ((view !== 'library' && view !== 'editor') || !isSettled) return;
    let isCurrent = true;
    const drop = (list: ImageFile[]) => {
      const before = last.current;
      last.current = { view, filter };
      dropHidden(list, before?.view !== view, !!before && before.filter !== filter);
    };
    // A rating, flag or label that hides its photo moves on to the next one once it is saved. That goes first.
    if (getPendingLibraryVisibleOrder()) {
      afterPendingLibraryMetadataWrites(() =>
        queueMicrotask(() => {
          if (isCurrent) drop(computeCurrentSortedLibrary());
        }),
      );
    } else drop(shown);
    return () => {
      isCurrent = false;
    };
  }, [view, isSettled, shown, multiSelectedPaths, activePath, filter]);
}
