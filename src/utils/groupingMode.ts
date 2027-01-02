import { selectActiveSmartAlbum, selectSmartAlbumGrouping, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import type { ImageFile } from '../types/library';
import type { GroupingMode } from '../types/settings';
import { findImage } from './imageFlags';
import { canBeGrouped, expandGroupedPaths } from './imageGrouping';

export function getGroupingMode(fallback?: GroupingMode): GroupingMode {
  return (
    selectSmartAlbumGrouping(useLibraryStore.getState()) ??
    fallback ??
    useSettingsStore.getState().appSettings?.grouping ??
    'off'
  );
}

/** The photos and the other halves of their pairs, but only the halves that the library shows together. */
export function expandShownGroups(images: ImageFile[], paths: string[], grouping?: GroupingMode): string[] {
  const groupEditedFiles = useSettingsStore.getState().appSettings?.groupEditedFiles ?? true;
  return expandGroupedPaths(
    images.filter((image) => canBeGrouped(image, groupEditedFiles)),
    paths,
    getGroupingMode(grouping),
  );
}

/** The files of each photo as the library shows it: both halves of a pair, or one file. Those in `paths` come first. */
export function shownPhotos(images: ImageFile[], paths: string[]): string[][] {
  const groupEditedFiles = useSettingsStore.getState().appSettings?.groupEditedFiles ?? true;
  const files = expandShownGroups(images, paths);
  if (getGroupingMode() === 'off') return files.map((path) => [path]);
  const photos = new Map<string, string[]>();
  for (const path of files) {
    const image = findImage(images, path);
    const key = image && canBeGrouped(image, groupEditedFiles) ? `pair ${image.group_id}` : path;
    const halves = photos.get(key);
    if (halves) halves.push(path);
    else photos.set(key, [path]);
  }
  return [...photos.values()];
}

export function useGroupingMode(): GroupingMode {
  const smartAlbumGrouping = useLibraryStore(selectSmartAlbumGrouping);
  const globalGrouping = useSettingsStore((state) => state.appSettings?.grouping ?? 'off');
  return smartAlbumGrouping ?? globalGrouping;
}

export async function changeGroupingMode(grouping: GroupingMode): Promise<void> {
  const library = useLibraryStore.getState();
  if (selectActiveSmartAlbum(library)) {
    library.setLibrary({ smartAlbumGrouping: grouping });
    return;
  }

  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (appSettings) await handleSettingsChange({ ...appSettings, grouping });
}
