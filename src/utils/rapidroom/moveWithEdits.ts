import { requestedImagePath } from '../../hooks/useRapidRoomNavigation';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { followReviewPaths } from '../../store/useReviewStore';
import { useUIStore } from '../../store/useUIStore';
import { photoEditorImage } from '../../store/videoIntegration';
import { moveSyncSources } from '../autoSyncBatch';
import { coversPhotos, flushEditorDraftForImage, holdEditorSaves, placesOf } from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';
import { forgetNames } from '../thumbnails';
import { libraryMetadataWritesSaved } from '../libraryMetadataWrites';
import { failedPhotoPath } from './failedPhoto';
import { invalidateListedExif } from './listedExif';
import { holdRatings, noteNewNames } from './pendingValues';

/**
 * Runs a command that moves photos or folders. Edits made before it are saved first, later ones and
 * ratings go to the new place, and so does the open photo. `movedBy` gives the new path for each old one.
 */
export const moveWithEdits = <T>(...args: Parameters<typeof move<T>>) =>
  holdRatings(move<T>(...args), coversPhotos(args[0]));

/** The Editor goes along with its photo, also with one that was just clicked and is still opening. */
const followOpenPhoto = async (follow: (path: string) => string) => {
  const { activeView, imageSelectHandler } = useUIStore.getState();
  const inEditor = activeView === 'editor';
  const open = photoEditorImage();
  const clicked = requestedImagePath();
  const isOpening =
    clicked && clicked !== open?.path && (open || inEditor) && useLibraryStore.getState().libraryActivePath === clicked;
  const path = [isOpening && clicked, open?.path, failedPhotoPath()].find((name) => name && follow(name) !== name);
  if (!path) return false;
  if (inEditor || path !== open?.path) {
    await imageSelectHandler?.(follow(path), inEditor);
  } else {
    flushEditorDraftForImage(open);
    useEditorStore.getState().setEditor({ selectedImage: null });
  }
  return true;
};

async function move<T>(
  paths: string[],
  run: () => Promise<T>,
  movedBy: (result: T) => Record<string, string>,
): Promise<T> {
  const release = await holdEditorSaves(photoEditorImage(), paths);
  let moved = new Map<string, string>();
  const follow = (path: string) => {
    const from = placesOf(path).find((place) => moved.has(place));
    return from === undefined ? path : moved.get(from)! + path.slice(from.length);
  };
  try {
    // Stars and keywords given while it waited to begin.
    await libraryMetadataWritesSaved(coversPhotos(paths));
    const result = await run();
    moved = new Map(Object.entries(movedBy(result)));
    const listed = useLibraryStore.getState().imageList.map((image) => image.path);
    const names = [...moved.keys(), ...listed].filter((path) => follow(path) !== path);
    // The old names keep what is shown: a photo can stay there too (undo of a move onto itself).
    invalidateListedExif(names);
    if (names.length > 0) forgetNames(names.map(follow));
    moveSyncSources(follow);
    followReviewPaths(follow);
    // Again: another one can have been clicked while the first opened.
    if (await followOpenPhoto(follow)) await followOpenPhoto(follow);
    // Last, because opening another photo puts the old one in the cache.
    globalImageCache.deleteWhere((path) => follow(path) !== path);
    return result;
  } finally {
    const named = [...moved.values()];
    release(follow, named);
    noteNewNames(follow, named);
  }
}
