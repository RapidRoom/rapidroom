// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { mockCommand } from '../test/tauriMock';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { AppNavigationProps, useAppNavigation } from './useAppNavigation';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibrary = useLibraryStore.getState();
const initialProcess = useProcessStore.getState();
const roots: Root[] = [];
const FOLDER = '/mnt/nas/photos';
const OFFLINE = { path: FOLDER, snapshotAt: 1_700_000_000 };

afterEach(async () => {
  for (const root of roots.splice(0)) await act(async () => root.unmount());
  useLibraryStore.setState(initialLibrary, true);
  useProcessStore.setState(initialProcess, true);
});

function row(path: string): ImageFile {
  return { path, modified: 1, is_edited: false, rating: 0, flag: null, tags: null, exif: null } as ImageFile;
}

function createRefs(): AppNavigationProps['refs'] {
  return {
    transformWrapperRef: { current: null },
    preloadedDataRef: { current: null },
    cachedEditStateRef: { current: null },
    selectedImagePathRef: { current: null },
    isBackendReadyRef: { current: false },
    latestRenderedJobIdRef: { current: 0 },
    previewJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
    prevAdjustmentsRef: { current: null },
  };
}

async function mountNavigation(clearThumbnailQueue = vi.fn()) {
  let navigation!: ReturnType<typeof useAppNavigation>;
  function Harness() {
    navigation = useAppNavigation({ clearThumbnailQueue, refs: createRefs() });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  roots.push(root);
  await act(async () => root.render(createElement(Harness)));
  return navigation;
}

function showOfflineSnapshot() {
  useLibraryStore.setState({
    currentFolderPath: FOLDER,
    offlineFolder: OFFLINE,
    imageList: [row(`${FOLDER}/a.arw`)],
  });
  useProcessStore.setState({ thumbnails: { [`${FOLDER}/a.arw`]: 'asset://cache/k1_small.jpg' } });
}

const retry = (navigation: ReturnType<typeof useAppNavigation>) =>
  navigation.handleSelectSubfolder(FOLDER, false, undefined, true, true);

describe('Retry on an offline folder', () => {
  it('keeps the guards on while the listing is pending and after it fails', async () => {
    let fail!: (error: Error) => void;
    mockCommand(Invokes.ListImagesInDir, () => new Promise((_, reject) => (fail = reject)));
    showOfflineSnapshot();
    const navigation = await mountNavigation();

    let pending!: Promise<void>;
    act(() => {
      pending = retry(navigation);
    });
    await act(async () => Promise.resolve());
    expect(useLibraryStore.getState().offlineFolder).toEqual(OFFLINE);
    expect(guardOfflineCommand(Invokes.SetRatingForPaths)).toBe(false);

    await act(async () => {
      fail(new Error('Host is down'));
      await pending;
    });
    expect(useLibraryStore.getState().offlineFolder).toEqual(OFFLINE);
    expect(useLibraryStore.getState().imageList.map((image) => image.path)).toEqual([`${FOLDER}/a.arw`]);
    expect(guardOfflineCommand(Invokes.SetRatingForPaths)).toBe(false);
  });

  it('turns the guards off and asks for fresh thumbnails once the folder is live again', async () => {
    mockCommand(Invokes.ListImagesInDir, () => ({
      images: [row(`${FOLDER}/a.arw`), row(`${FOLDER}/new.arw`)],
      offline: false,
      snapshotAt: null,
      truncated: false,
    }));
    mockCommand(Invokes.ReadExifForPaths, () => ({}));
    showOfflineSnapshot();
    const clearThumbnailQueue = vi.fn();
    const navigation = await mountNavigation(clearThumbnailQueue);

    await act(async () => retry(navigation));

    expect(useLibraryStore.getState().offlineFolder).toBeNull();
    expect(guardOfflineCommand(Invokes.SetRatingForPaths)).toBe(true);
    expect(clearThumbnailQueue).toHaveBeenCalled();
    expect(useProcessStore.getState().thumbnails).toEqual({});
    expect(useLibraryStore.getState().imageList.map((image) => image.path)).toEqual([
      `${FOLDER}/a.arw`,
      `${FOLDER}/new.arw`,
    ]);
  });

  it('keeps the banner with the new date when the folder is still offline', async () => {
    mockCommand(Invokes.ListImagesInDir, () => ({
      images: [row(`${FOLDER}/a.arw`)],
      offline: true,
      snapshotAt: 1_700_000_500,
      truncated: true,
    }));
    showOfflineSnapshot();
    const clearThumbnailQueue = vi.fn();
    const navigation = await mountNavigation(clearThumbnailQueue);

    await act(async () => retry(navigation));

    expect(useLibraryStore.getState().offlineFolder).toEqual({
      path: FOLDER,
      snapshotAt: 1_700_000_500,
      truncated: true,
    });
    expect(clearThumbnailQueue).not.toHaveBeenCalled();
    expect(useProcessStore.getState().thumbnails[`${FOLDER}/a.arw`]).toBe('asset://cache/k1_small.jpg');
  });
});

describe('Opening an offline catalog folder', () => {
  it('shows the stored EXIF and sort values and stays read-only without a last-seen date', async () => {
    const photo = `${FOLDER}/a.arw`;
    const reads: unknown[] = [];
    mockCommand(Invokes.ListImagesInDir, () => ({
      images: [row(photo)],
      offline: true,
      snapshotAt: null,
      truncated: false,
    }));
    mockCommand(Invokes.ReadSortValues, (args) => {
      reads.push(args);
      return [['2026-12-05T10:00:00', 800, null, null, null]];
    });
    mockCommand(Invokes.ReadExifForPaths, (args) => {
      reads.push(args);
      return { [photo]: { Model: 'ILCE-7CM2' } };
    });
    useLibraryStore.setState({ sortCriteria: { key: 'iso', order: 'asc' } as never });
    const navigation = await mountNavigation();

    await act(async () => navigation.handleSelectSubfolder(FOLDER));

    const library = useLibraryStore.getState();
    expect(library.offlineFolder).toEqual({ path: FOLDER, snapshotAt: null, truncated: false });
    expect(guardOfflineCommand(Invokes.SetRatingForPaths)).toBe(false);
    expect(library.exifByPath[photo]).toEqual({ Model: 'ILCE-7CM2' });
    expect(library.exifSortValues[photo]?.[1]).toBe(800);
    expect(reads).toHaveLength(2);
    for (const args of reads) expect(args).toMatchObject({ offline: true });
  });
});

it('takes the offline folder off the screen as soon as an album opens beside the editor', async () => {
  mockCommand(Invokes.GetAlbumImages, () => new Promise(() => {}));
  showOfflineSnapshot();
  const navigation = await mountNavigation();

  act(() => {
    void navigation.handleSelectAlbum('linked', 'Opened files', [], true);
    expect(useLibraryStore.getState().offlineFolder).toBeNull();
  });
});
