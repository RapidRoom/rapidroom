import { computeCurrentSortedLibrary } from '../../hooks/useSortedLibrary';
import { useLibraryStore } from '../../store/useLibraryStore';
import { reviewKindOf } from '../../store/useReviewStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import type { ImageFile } from '../../types/library';
import { LibraryDisplayMode, LibraryViewMode } from '../../types/settings';
import { captureSortTime } from '../captureTime';
import { groupImagesByFolder } from './folderGroups';

const byName = new Intl.Collator(undefined, { numeric: true });

const shownImages = (): Array<ImageFile> => {
  const images = computeCurrentSortedLibrary();
  const { activeAlbumId, currentFolderPath } = useLibraryStore.getState();
  const { appSettings } = useSettingsStore.getState();
  // The grid and the list put the photos of each folder together, Culling and the filmstrip don't.
  const isByFolder =
    useUIStore.getState().activeView === 'library' &&
    appSettings?.libraryDisplayMode !== LibraryDisplayMode.Cull &&
    appSettings?.libraryViewMode === LibraryViewMode.Recursive &&
    !reviewKindOf(activeAlbumId);
  return isByFolder ? groupImagesByFolder(images, currentFolderPath).flatMap((group) => group.images) : images;
};

/** The photos in the order shown; those that aren't shown come last, by capture time. */
export const inShownOrder = (paths: Array<string>): Array<string> => {
  if (paths.length < 2) return paths;
  const places = new Map(shownImages().map((image, index) => [image.path, index]));
  const hidden = new Set(paths.filter((path) => !places.has(path)));
  const times = new Map<string, number>();
  if (hidden.size > 0) {
    const { exifByPath, imageList } = useLibraryStore.getState();
    for (const image of imageList) {
      if (!hidden.has(image.path)) continue;
      const time = captureSortTime(exifByPath[image.path] ?? image.exif, image.capture_time_override);
      if (time !== null) times.set(image.path, time);
    }
  }
  const before = (a: number | undefined, b: number | undefined) =>
    a === b ? 0 : a === undefined ? 1 : b === undefined ? -1 : a - b;
  return [...paths].sort(
    (a, b) => before(places.get(a), places.get(b)) || before(times.get(a), times.get(b)) || byName.compare(a, b),
  );
};

/** For a stack: the photo clicked first stays its cover. */
export const coverFirst = (paths: Array<string>): Array<string> => [
  ...paths.slice(0, 1),
  ...inShownOrder(paths.slice(1)),
];
