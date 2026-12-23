// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { useExternalEditSession } from './useExternalEditSession';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { invoke, mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { Album } from '../types/library';
import { CARD_OPENED_ALBUM_ID } from '../utils/cardMode';
import { isOfflineBrowsing } from '../utils/offlinePolicy';

vi.mock('i18next', () => ({ default: { t: (key: string) => key } }));
vi.mock('../store/videoIntegration', () => ({
  confirmProjectLeave: () => Promise.resolve(true),
  isProjectPath: () => false,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibraryState = useLibraryStore.getState();
const initialProcessState = useProcessStore.getState();
let root: Root | undefined;

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  useLibraryStore.setState(initialLibraryState, true);
  useProcessStore.setState(initialProcessState, true);
});

async function openBatch(
  paths: Array<string>,
  generation: { current: number },
  selectAlbum: () => Promise<true>,
  selectImage = vi.fn(),
) {
  const openImage = vi.fn(() => Promise.resolve());
  useProcessStore.getState().setProcess({ filesToOpen: { paths, skipped: 0, immichAsset: null } });
  function Harness() {
    useExternalEditSession(selectImage, openImage, selectAlbum, generation);
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(createElement(Harness)));
  return { selectImage };
}

it('keeps a card batch session-only and read-only', async () => {
  useLibraryStore.setState({ cardBrowseRoot: '/card' });
  const selectAlbum = vi.fn(() => Promise.resolve(true as const));
  const { selectImage } = await openBatch(['/card/a.raw', '/card/b.raw'], { current: 0 }, selectAlbum);

  expect(selectImage).toHaveBeenCalledWith('/card/a.raw');
  expect(selectAlbum).toHaveBeenCalledWith(
    CARD_OPENED_ALBUM_ID,
    'library.opened.title',
    ['/card/a.raw', '/card/b.raw'],
    true,
    true,
    true,
    '/card',
  );
  expect(invoke).not.toHaveBeenCalledWith(Invokes.SetOpenedAlbum, expect.anything());
  expect(invoke).not.toHaveBeenCalledWith(Invokes.GetAlbums);
});

it('does not select or enter an empty opened album', async () => {
  mockCommand(Invokes.SetOpenedAlbum, () => ({
    type: 'album',
    id: 'opened-files',
    name: 'Opened files',
    images: [],
  }));
  const selectAlbum = vi.fn(() => Promise.resolve(true as const));
  const { selectImage } = await openBatch(['/outside/a.raw', '/outside/b.raw'], { current: 0 }, selectAlbum);
  await act(async () => Promise.resolve());

  expect(selectImage).not.toHaveBeenCalled();
  expect(selectAlbum).not.toHaveBeenCalled();
});

it('drops a stale batch when navigation advances during album creation', async () => {
  let resolveOpened!: (album: Album) => void;
  mockCommand(
    Invokes.SetOpenedAlbum,
    () =>
      new Promise<Album>((resolve) => {
        resolveOpened = resolve;
      }),
  );
  const generation = { current: 0 };
  const selectAlbum = vi.fn(() => Promise.resolve(true as const));
  const { selectImage } = await openBatch(['/outside/a.raw', '/outside/b.raw'], generation, selectAlbum);
  expect(invoke).toHaveBeenCalledWith(Invokes.SetOpenedAlbum, expect.anything());

  generation.current += 1;
  await act(async () => {
    resolveOpened({ type: 'album', id: 'opened-files', name: 'Opened files', images: ['/outside/a.raw'] });
    await Promise.resolve();
  });

  expect(selectImage).not.toHaveBeenCalled();
  expect(selectAlbum).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalledWith(Invokes.GetAlbums);
});

it('opens a linked Immich photo while an offline folder is on screen', async () => {
  const path = '/cache/immich/a.arw';
  mockCommand('immich_get_images', () => [{ path, is_virtual_copy: false }]);
  useLibraryStore.setState({ offlineFolder: { path: '/nas', snapshotAt: 1, truncated: false } });
  // Like `handleSelectAlbum`: the offline folder leaves the screen before the photos are listed.
  let finish!: (listed: true) => void;
  const selectAlbum = vi.fn(() => {
    useLibraryStore.setState({ offlineFolder: null });
    return new Promise<true>((resolve) => {
      finish = resolve;
    });
  });
  const offlineAtOpen: Array<boolean> = [];
  const selectImage = vi.fn(() => offlineAtOpen.push(isOfflineBrowsing()));
  useProcessStore.getState().setProcess({
    filesToOpen: { paths: [], skipped: 0, immichAsset: '0a5e1c62-6c0f-4b3e-9d0a-0f6f1f0d2c11' },
  });
  function Harness() {
    useExternalEditSession(selectImage, vi.fn(), selectAlbum, { current: 0 });
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(createElement(Harness)));

  expect(selectImage).toHaveBeenCalledWith(path);
  expect(offlineAtOpen).toEqual([false]);
  await act(async () => finish(true));
});
