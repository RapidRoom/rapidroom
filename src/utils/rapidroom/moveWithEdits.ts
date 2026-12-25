import { useEditorStore } from '../../store/useEditorStore';
import { followReviewPaths } from '../../store/useReviewStore';
import { useUIStore } from '../../store/useUIStore';
import { photoEditorImage } from '../../store/videoIntegration';
import { moveSyncSources } from '../autoSyncBatch';
import { flushEditorDraftForImage, holdEditorSaves, isAtOrIn } from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';

/**
 * Runs a command that moves photos or folders. Edits made before it are saved first, later ones go
 * to the new place, and so does the open photo. `movedBy` gives the new path for each old one.
 */
export async function moveWithEdits<T>(
  paths: string[],
  move: () => Promise<T>,
  movedBy: (result: T) => Record<string, string>,
): Promise<T> {
  const release = await holdEditorSaves(photoEditorImage(), paths);
  let moved: Array<[string, string]> = [];
  const follow = (path: string) => {
    const change = moved.find(([from]) => isAtOrIn(path, from));
    return change ? change[1] + path.slice(change[0].length) : path;
  };
  try {
    const result = await move();
    moved = Object.entries(movedBy(result));
    moveSyncSources(follow);
    followReviewPaths(follow);
    const open = photoEditorImage();
    if (open && follow(open.path) !== open.path) {
      const { activeView, imageSelectHandler } = useUIStore.getState();
      if (activeView === 'editor') {
        await imageSelectHandler?.(follow(open.path), true);
      } else {
        flushEditorDraftForImage(open);
        useEditorStore.getState().setEditor({ selectedImage: null });
      }
    }
    // Last, because opening another photo puts the old one in the cache.
    globalImageCache.deleteWhere((path) => follow(path) !== path);
    return result;
  } finally {
    release(follow);
  }
}
