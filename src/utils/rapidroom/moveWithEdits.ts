import { useEditorStore } from '../../store/useEditorStore';
import { followReviewPaths } from '../../store/useReviewStore';
import { useUIStore } from '../../store/useUIStore';
import { photoEditorImage } from '../../store/videoIntegration';
import { moveSyncSources } from '../autoSyncBatch';
import { coversPhotos, flushEditorDraftForImage, holdEditorSaves, placesOf } from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';
import { libraryMetadataWritesSaved } from '../libraryMetadataWrites';
import { failedPhotoPath } from './failedPhoto';
import { holdRatings, noteNewNames } from './pendingValues';

/**
 * Runs a command that moves photos or folders. Edits made before it are saved first, later ones and
 * ratings go to the new place, and so does the open photo. `movedBy` gives the new path for each old one.
 */
export const moveWithEdits = <T>(...args: Parameters<typeof move<T>>) =>
  holdRatings(move<T>(...args), coversPhotos(args[0]));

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
    moveSyncSources(follow);
    followReviewPaths(follow);
    const open = photoEditorImage();
    const path = open?.path ?? failedPhotoPath();
    if (path && follow(path) !== path) {
      const { activeView, imageSelectHandler } = useUIStore.getState();
      if (activeView === 'editor') {
        await imageSelectHandler?.(follow(path), true);
      } else if (open) {
        flushEditorDraftForImage(open);
        useEditorStore.getState().setEditor({ selectedImage: null });
      }
    }
    // Last, because opening another photo puts the old one in the cache.
    globalImageCache.deleteWhere((path) => follow(path) !== path);
    return result;
  } finally {
    const named = [...moved.values()];
    release(follow, named);
    noteNewNames(follow, named);
  }
}
