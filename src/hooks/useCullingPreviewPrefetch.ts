import { useEffect, useMemo, useRef, useState } from 'react';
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
      state.setPreview(path, cached.url, thumbKey, cached.dimensions);
      return true;
    },
    loadAdjustments: async (path) => {
      const metadata = await invoke<{ adjustments: Record<string, unknown> | null }>('load_metadata', { path });
      return metadata.adjustments && !metadata.adjustments.is_null ? metadata.adjustments : {};
    },
    warm: async (path, generation) => {
      await retainUpdates.catch(() => undefined);
      await invoke('warm_culling_decode', { path, generation });
    },
    render: async (path, jsAdjustments, generation) => {
      await retainUpdates.catch(() => undefined);
      return invoke<Uint8Array>('generate_culling_preview_for_path', { path, jsAdjustments, generation });
    },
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
      state.setPreview(
        path,
        preview.url,
        thumbKey,
        { width: preview.width, height: preview.height },
        useLibraryStore.getState().multiSelectedPaths.slice(-6),
      );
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
  const signature = JSON.stringify(
    cullingPreviewWindow(paths, visible, active).map((path) => ({
      path,
      thumbKey: cullingPreviewKey(medium[path] || small[path] || ''),
    })),
  );
  // The library stays mounted behind the editor, where culling renders would only slow the editor down.
  // Pause there and catch up with the latest edits when the library is shown again.
  const hidden = useUIStore((state) => state.activeView === 'editor') && hasEditorImage;
  const retained = active && visible.includes(active) ? active : null;
  // Keep the selected photo's request as it was when the editor opened. The editor may be waiting on that decode
  // (load_image joins it); cancelling it would make the editor start the decode again. Edits don't change this key.
  const selectedRequest = useRef('[]');
  if (!hidden) {
    selectedRequest.current = JSON.stringify(
      (JSON.parse(signature) as CullingPreviewRequest[]).filter((request) => request.path === retained),
    );
  }
  const wanted = hidden ? selectedRequest.current : signature;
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
  useEffect(() => setRetainedPath(retained), [retained]);
  // load_image promotes the retained decode when the editor opens, which clears the backend's retained path.
  // Send it again when the library comes back so the selected photo's warm decode is reused.
  const wasHidden = useRef(false);
  useEffect(() => {
    if (wasHidden.current && !hidden) setRetainedPath(retained);
    wasHidden.current = hidden;
  }, [hidden, retained]);
  useEffect(() => {
    const requests = JSON.parse(wanted) as CullingPreviewRequest[];
    setFailures((prior) =>
      Object.fromEntries(
        Object.entries(prior).filter(([path, key]) =>
          requests.some((request) => request.path === path && request.thumbKey === key),
        ),
      ),
    );
    queue.update(requests, retained);
  }, [queue, retained, wanted]);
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
