import { useRef, useCallback, useMemo, useEffect } from 'react';
import { invoke, convertFileSrc } from '@tauri-apps/api/core';
import debounce from 'lodash.debounce';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { Invokes } from '../types/invokes';
import { LibraryViewMode } from '../types/settings';

interface CachedThumbnail {
  path: string;
  thumbnailPath: string;
  previewPath: string;
}

export function useThumbnails() {
  const generatedRef = useRef<Set<string>>(new Set());
  const pendingQueueRef = useRef<Set<string>>(new Set());

  const flushQueueToBackend = useMemo(
    () =>
      debounce(
        () => {
          const pathsToSend = Array.from(pendingQueueRef.current);
          if (pathsToSend.length === 0) return;

          for (let i = pathsToSend.length - 1; i > 0; i--) {
            const j = Math.floor(Math.random() * (i + 1));
            [pathsToSend[i], pathsToSend[j]] = [pathsToSend[j], pathsToSend[i]];
          }

          invoke('update_thumbnail_queue', { paths: pathsToSend }).catch((err) => {
            console.error('Failed to update thumbnail queue:', err);
          });

          pendingQueueRef.current.clear();
        },
        150,
        { maxWait: 300 },
      ),
    [],
  );

  const requestThumbnails = useCallback(
    (visiblePaths: string[]) => {
      const offlineFolder = useLibraryStore.getState().offlineFolder;
      if (offlineFolder) {
        const paths = visiblePaths.filter((path) => !generatedRef.current.has(path));
        paths.forEach((path) => generatedRef.current.add(path));
        if (paths.length === 0) return;
        void invoke<CachedThumbnail[]>(Invokes.GetCachedThumbnails, {
          paths,
          folderPath: offlineFolder.path,
          recursive: useSettingsStore.getState().appSettings?.libraryViewMode === LibraryViewMode.Recursive,
        })
          .then((cached) => {
            if (useLibraryStore.getState().offlineFolder?.path !== offlineFolder.path) return;
            useProcessStore.getState().setProcess((state) => {
              const thumbnails = { ...state.thumbnails };
              const mediumThumbnails = { ...state.mediumThumbnails };
              for (const item of cached) {
                thumbnails[item.path] = convertFileSrc(item.thumbnailPath.replace(/\\/g, '/'));
                mediumThumbnails[item.path] = convertFileSrc(item.previewPath.replace(/\\/g, '/'));
              }
              return { thumbnails, mediumThumbnails };
            });
          })
          .catch((error) => console.error('Failed to load cached offline thumbnails:', error));
        return;
      }

      let addedToQueue = false;

      visiblePaths.forEach((p) => {
        if (!generatedRef.current.has(p) && !pendingQueueRef.current.has(p)) {
          pendingQueueRef.current.add(p);
          addedToQueue = true;
        }
      });

      if (addedToQueue) {
        flushQueueToBackend();
      }
    },
    [flushQueueToBackend],
  );

  const markGenerated = useCallback((path: string) => {
    generatedRef.current.add(path);
    pendingQueueRef.current.delete(path);
  }, []);

  const clearThumbnailQueue = useCallback(() => {
    generatedRef.current.clear();
    pendingQueueRef.current.clear();
    flushQueueToBackend.cancel();
    invoke('update_thumbnail_queue', { paths: [] }).catch(console.error);
  }, [flushQueueToBackend]);

  useEffect(() => {
    return () => flushQueueToBackend.cancel();
  }, [flushQueueToBackend]);

  return { requestThumbnails, clearThumbnailQueue, markGenerated };
}
