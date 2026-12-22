// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearThumbnailQueue, requestThumbnails } from '../utils/thumbnails';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import type { AppSettings } from '../types/settings';
import { Invokes } from '../types/invokes';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';

const initialLibrary = useLibraryStore.getState();
const initialProcess = useProcessStore.getState();
const initialSettings = useSettingsStore.getState();

afterEach(() => {
  resetTauriMock();
  clearThumbnailQueue();
  useLibraryStore.setState(initialLibrary, true);
  useProcessStore.setState(initialProcess, true);
  useSettingsStore.setState(initialSettings, true);
});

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

    requestThumbnails(['/offline/a.jpg', '/offline/missing.jpg']);
    await Promise.resolve();
    await Promise.resolve();

    expect(lookup).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(Invokes.GetCachedThumbnails, {
      paths: ['/offline/a.jpg', '/offline/missing.jpg'],
    });
    expect(invoke).not.toHaveBeenCalledWith('update_thumbnail_queue', expect.anything());
    expect(useProcessStore.getState().thumbnails['/offline/a.jpg']).toContain(encodeURIComponent('/cache/a-small.jpg'));
    expect(useProcessStore.getState().thumbnails['/offline/missing.jpg']).toBeUndefined();

    requestThumbnails(['/offline/a.jpg', '/offline/missing.jpg']);
    expect(lookup).toHaveBeenCalledTimes(1);
  });
});
