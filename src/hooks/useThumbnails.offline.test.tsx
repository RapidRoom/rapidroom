// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useThumbnails } from './useThumbnails';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import type { AppSettings } from '../types/settings';
import { Invokes } from '../types/invokes';
import { invoke, mockCommand } from '../test/tauriMock';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibrary = useLibraryStore.getState();
const initialProcess = useProcessStore.getState();
const initialSettings = useSettingsStore.getState();
const roots: Root[] = [];

afterEach(async () => {
  for (const root of roots.splice(0)) await act(async () => root.unmount());
  useLibraryStore.setState(initialLibrary, true);
  useProcessStore.setState(initialProcess, true);
  useSettingsStore.setState(initialSettings, true);
});

async function mountThumbnails() {
  let thumbnails!: ReturnType<typeof useThumbnails>;
  function Harness() {
    thumbnails = useThumbnails();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  roots.push(root);
  await act(async () => root.render(createElement(Harness)));
  return thumbnails;
}

describe('offline thumbnails', () => {
  it('loads only cached files and never queues missing originals', async () => {
    const lookup = vi.fn(() => [
      { path: '/offline/a.jpg', thumbnailPath: '/cache/a-small.jpg', previewPath: '/cache/a-medium.jpg' },
    ]);
    mockCommand(Invokes.GetCachedThumbnails, lookup);
    mockCommand('update_thumbnail_queue', () => {
      throw new Error('offline source generation must not be queued');
    });
    useLibraryStore.setState({ offlineFolder: { path: '/offline', snapshotAt: 123 } });
    useSettingsStore.setState({ appSettings: { libraryViewMode: 'flat' } as AppSettings });
    const thumbnails = await mountThumbnails();

    act(() => thumbnails.requestThumbnails(['/offline/a.jpg', '/offline/missing.jpg']));
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(lookup).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(Invokes.GetCachedThumbnails, {
      paths: ['/offline/a.jpg', '/offline/missing.jpg'],
      folderPath: '/offline',
      recursive: false,
    });
    expect(invoke).not.toHaveBeenCalledWith('update_thumbnail_queue', expect.anything());
    expect(useProcessStore.getState().thumbnails['/offline/a.jpg']).toContain(encodeURIComponent('/cache/a-small.jpg'));
    expect(useProcessStore.getState().thumbnails['/offline/missing.jpg']).toBeUndefined();

    act(() => thumbnails.requestThumbnails(['/offline/a.jpg', '/offline/missing.jpg']));
    expect(lookup).toHaveBeenCalledTimes(1);
  });
});
