import { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import {
  CullingPreviewQueue,
  cullingPreviewWindow,
  cullingPreviewKey,
  type CullingPreviewRequest,
} from '../utils/cullingPreviewQueue';

// Serialize cancellation and decode-cache retention across remounts too; an old view's late batch must not cancel a new view.
let batches: Promise<number> = Promise.resolve(0);
let retainUpdates: Promise<void> = Promise.resolve();

function setRetainedPath(path: string | null): void {
  retainUpdates = retainUpdates.catch(() => undefined).then(() => invoke<void>('set_culling_retain_path', { path }));
  void retainUpdates.catch(() => undefined);
}

async function invokeCullingWork<T>(command: string, args: Record<string, unknown>): Promise<T> {
  await retainUpdates.catch(() => undefined);
  // The editor may have opened while this request was waiting on IPC.
  if (useUIStore.getState().activeView === 'editor' && useEditorStore.getState().selectedImage) {
    throw new Error('Culling preview cancelled');
  }
  return invoke<T>(command, args);
}

function shownPaths(): string[] {
  const { cullingPanePaths, multiSelectedPaths } = useLibraryStore.getState();
  return cullingPanePaths ?? multiSelectedPaths.slice(-6);
}

function createQueue(reportFailure: (path: string) => void): CullingPreviewQueue {
  return new CullingPreviewQueue({
    beginBatch: () => {
      batches = batches.catch(() => 0).then(() => invoke<number>('begin_culling_preview_batch'));
      return batches;
    },
    cached: ({ path, thumbKey }) => {
      const state = useProcessStore.getState();
      const cached = state.previews[path];
      if (!cached || cached.thumbKey !== thumbKey) return false;
      state.setPreview(path, cached.url, thumbKey, cached.dimensions, shownPaths());
      return true;
    },
    loadAdjustments: async (path) => {
      const metadata = await invoke<{ adjustments: Record<string, unknown> | null }>('load_metadata', { path });
      return metadata.adjustments && !metadata.adjustments.is_null ? metadata.adjustments : {};
    },
    warm: (path, generation) => invokeCullingWork<void>('warm_culling_decode', { path, generation }),
    render: (path, jsAdjustments, generation) =>
      invokeCullingWork<Uint8Array>('generate_culling_preview_for_path', { path, jsAdjustments, generation }),
    prepare: async (bytes) => {
      const url = URL.createObjectURL(new Blob([new Uint8Array(bytes)], { type: 'image/jpeg' }));
      try {
        const image = new Image();
        image.src = url;
        await image.decode();
        if (!image.naturalWidth || !image.naturalHeight) throw new Error('Empty culling preview');
        return { url, width: image.naturalWidth, height: image.naturalHeight };
      } catch (error) {
        URL.revokeObjectURL(url);
        throw error;
      }
    },
    commit: ({ path, thumbKey }, preview) => {
      const state = useProcessStore.getState();
      if (cullingPreviewKey(state.mediumThumbnails[path] || state.thumbnails[path] || '') !== thumbKey) return false;
      state.setPreview(path, preview.url, thumbKey, { width: preview.width, height: preview.height }, shownPaths());
      return true;
    },
    release: (url) => URL.revokeObjectURL(url),
    failed: (path, error) => {
      console.error('Could not prepare culling preview:', path, error);
      reportFailure(path);
    },
  });
}

export function useCullingPreviewPrefetch(
  paths: string[],
  visible: string[],
  active: string | null,
): Record<string, string> {
  const medium = useProcessStore((state) => state.mediumThumbnails);
  const small = useProcessStore((state) => state.thumbnails);
  const hasEditorImage = useEditorStore((state) => !!state.selectedImage);
  const hidden = useUIStore((state) => state.activeView === 'editor') && hasEditorImage;
  const signature = hidden
    ? '[]'
    : JSON.stringify(
        cullingPreviewWindow(paths, visible, active).map((path) => ({
          path,
          thumbKey: cullingPreviewKey(medium[path] || small[path] || ''),
        })),
      );
  const retained = active && visible.includes(active) ? active : null;
  const [failures, setFailures] = useState<Record<string, string>>({});
  const queue = useMemo(
    () =>
      createQueue((path) => {
        const state = useProcessStore.getState();
        const key = cullingPreviewKey(state.mediumThumbnails[path] || state.thumbnails[path] || '');
        setFailures((prior) => ({ ...prior, [path]: key }));
      }),
    [],
  );
  // load_image promotes the retained decode when the editor opens, which clears the backend's retained path.
  // Send it again when the library comes back so the selected photo's warm decode is reused.
  useEffect(() => {
    if (!hidden) setRetainedPath(retained);
  }, [hidden, retained]);
  useEffect(() => {
    if (hidden) {
      queue.pause(retained);
      return;
    }
    const requests = JSON.parse(signature) as CullingPreviewRequest[];
    setFailures((prior) =>
      Object.fromEntries(
        Object.entries(prior).filter(([path, key]) =>
          requests.some((request) => request.path === path && request.thumbKey === key),
        ),
      ),
    );
    queue.update(requests, retained);
  }, [hidden, queue, retained, signature]);
  useEffect(
    () => () => {
      queue.stop();
      // load_image promotes the chosen entry when the editor takes over.
      if (useUIStore.getState().activeView !== 'editor') setRetainedPath(null);
    },
    [queue],
  );
  return failures;
}
