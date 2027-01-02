// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { RawStatus, type ExifSortValues, type ImageFile, type SmartAlbum } from '../types/library';
import { LibraryDisplayMode, LibraryViewMode, type AppSettings } from '../types/settings';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { followReviewPaths, reviewViewId, useReviewStore } from '../store/useReviewStore';
import { useUIStore } from '../store/useUIStore';
import { Panel } from '../types/ui';
import { createLightroomWorkspace } from '../utils/lightroomWorkspace';
import { mockCommand, invoke } from '../test/tauriMock';
import { useSettingsStore } from '../store/useSettingsStore';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { globalImageCache } from '../utils/ImageLRUCache';
import { holdPhotoWrites } from '../utils/photoWriteQueue';
import { forgetNames, reloadExif } from '../utils/thumbnails';
import { AppNavigationProps, useAppNavigation } from './useAppNavigation';
import { useSavedHistorySync } from './useRapidRoomHistory';
import { debouncedSave, waitForPendingEditorSaves } from './useEditorActions';
import { CARD_OPENED_ALBUM_ID } from '../utils/cardMode';
import { editorDraftWrite, loadSavedHistory, useSavedHistoryStore, type SavedHistory } from '../utils/savedHistory';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialLibraryState = useLibraryStore.getState();
const initialUiState = useUIStore.getState();
const initialSettingsState = useSettingsStore.getState();
const initialSavedHistoryState = useSavedHistoryStore.getState();
vi.mock('@tauri-apps/api/path', () => ({
  resolve: async (path: string) => (path.startsWith('/') ? path : '/cwd/' + path),
  dirname: async (path: string) => path.slice(0, path.lastIndexOf('/')),
  homeDir: async () => '/home/test',
}));

afterEach(() => {
  globalImageCache.clear();
  useEditorStore.setState(initialEditorState, true);
  useLibraryStore.setState(initialLibraryState, true);
  useUIStore.setState(initialUiState, true);
  useSettingsStore.setState(initialSettingsState, true);
  useSavedHistoryStore.setState(initialSavedHistoryState, true);
});

function selectedImage(path: string): SelectedImage {
  return {
    exif: {},
    height: 480,
    isRaw: true,
    isReady: true,
    path,
    thumbnailUrl: '',
    width: 640,
  };
}

function cacheImage(path: string) {
  globalImageCache.set(path, {
    adjustments: INITIAL_ADJUSTMENTS,
    histogram: null,
    waveform: null,
    finalPreviewUrl: null,
    uncroppedPreviewUrl: null,
    selectedImage: selectedImage(path),
    originalSize: { width: 640, height: 480 },
  });
}

function mockCachedImageLoads() {
  mockCommand('is_image_cached', () => true);
  mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480 }));
  mockCommand(Invokes.LoadMetadata, ({ path } = {}) => ({
    adjustments: globalImageCache.get(path as string)?.adjustments ?? INITIAL_ADJUSTMENTS,
  }));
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

async function waitUntil(predicate: () => boolean) {
  for (let i = 0; i < 20; i += 1) {
    if (predicate()) return;
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  }
  expect(predicate()).toBe(true);
}

async function mountNavigation(refs: AppNavigationProps['refs']) {
  let navigation!: ReturnType<typeof useAppNavigation>;
  function Harness() {
    navigation = useAppNavigation({ clearThumbnailQueue: () => {}, refs });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  return { navigation, unmount: () => act(async () => root.unmount()) };
}

describe('useAppNavigation cached image refresh', () => {
  it('ignores a late cached load result after navigation to another photo', async () => {
    const pathA = '/photos/cached.NEF';
    const pathB = '/photos/next.NEF';
    cacheImage(pathA);
    mockCommand('is_image_cached', ({ path } = {}) => path === pathA);
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { is_null: true } }));

    let resolveLoadImage!: (result: unknown) => void;
    const pendingLoad = new Promise((resolve) => {
      resolveLoadImage = resolve;
    });
    mockCommand(Invokes.LoadImage, () => pendingLoad);

    const refs = createRefs();
    const { navigation, unmount } = await mountNavigation(refs);
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      expect(useEditorStore.getState().selectedImage?.path).toBe(pathA);

      await act(async () => navigation.handleImageSelect(pathB));
      expect(useEditorStore.getState().selectedImage?.path).toBe(pathB);
      expect(useEditorStore.getState().selectedImage?.isReady).toBe(false);

      await act(async () => {
        resolveLoadImage({ width: 111, height: 222 });
        await pendingLoad;
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      await waitUntil(() => refs.selectedImagePathRef.current === pathB);

      expect(useEditorStore.getState().selectedImage?.path).toBe(pathB);
      expect(useEditorStore.getState().originalSize).not.toEqual({ width: 111, height: 222 });
    } finally {
      await unmount();
    }
  });
});

describe('per-photo edit history', () => {
  it('restores the history and index when switching away and back', async () => {
    const pathA = '/photos/history-a.NEF';
    const pathB = '/photos/history-b.NEF';
    cacheImage(pathA);
    cacheImage(pathB);
    mockCachedImageLoads();
    const editedA = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    const editedB = { ...INITIAL_ADJUSTMENTS, exposure: -1 };
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      await act(async () => useEditorStore.getState().pushHistory(editedA, 'Exposure +1'));
      globalImageCache.set(pathA, { ...globalImageCache.get(pathA)!, adjustments: editedA });

      await act(async () => navigation.handleImageSelect(pathB));
      await act(async () => useEditorStore.getState().pushHistory(editedB, 'Exposure -1'));
      await act(async () => navigation.handleImageSelect(pathA));

      expect(useEditorStore.getState().history).toEqual([INITIAL_ADJUSTMENTS, editedA]);
      expect(useEditorStore.getState().historyIndex).toBe(1);
      expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Exposure +1');
      await act(async () => useEditorStore.getState().undo());
      expect(useEditorStore.getState().adjustments).toEqual(INITIAL_ADJUSTMENTS);
      await act(async () => useEditorStore.getState().redo());
      expect(useEditorStore.getState().adjustments).toEqual(editedA);
    } finally {
      await unmount();
    }
  });

  it('keeps the saved stack when stale cache adjustments are followed by matching metadata', async () => {
    const pathA = '/photos/stale-cache-a.NEF';
    const pathB = '/photos/stale-cache-b.NEF';
    cacheImage(pathA);
    cacheImage(pathB);
    mockCachedImageLoads();
    const editedA = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      await act(async () => useEditorStore.getState().pushHistory(editedA, 'Exposure +1'));
      await act(async () => navigation.handleImageSelect(pathB));

      mockCommand(Invokes.LoadMetadata, ({ path } = {}) => ({
        adjustments: path === pathA ? editedA : INITIAL_ADJUSTMENTS,
      }));
      await act(async () => navigation.handleImageSelect(pathA));
      await waitUntil(() => useEditorStore.getState().history.length === 2);

      expect(useEditorStore.getState().history).toEqual([INITIAL_ADJUSTMENTS, editedA]);
      expect(useEditorStore.getState().historyIndex).toBe(1);
      expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Exposure +1');
    } finally {
      await unmount();
    }
  });

  it('starts fresh when the loaded adjustments differ from the saved current step', async () => {
    const pathA = '/photos/external-a.NEF';
    const pathB = '/photos/external-b.NEF';
    cacheImage(pathA);
    cacheImage(pathB);
    mockCachedImageLoads();
    const editedA = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    const external = { ...INITIAL_ADJUSTMENTS, exposure: 2 };
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      await act(async () => useEditorStore.getState().pushHistory(editedA, 'Exposure +1'));
      globalImageCache.set(pathA, { ...globalImageCache.get(pathA)!, adjustments: editedA });
      await act(async () => navigation.handleImageSelect(pathB));

      mockCommand(Invokes.LoadMetadata, () => ({ adjustments: external }));
      await act(async () => navigation.handleImageSelect(pathA));
      await waitUntil(
        () => useEditorStore.getState().history.length === 1 && useEditorStore.getState().adjustments.exposure === 2,
      );
      expect(useEditorStore.getState().history).toEqual([external]);
      expect(useEditorStore.getState().historyIndex).toBe(0);
      await act(async () => navigation.handleImageSelect(pathB));
      await act(async () => navigation.handleImageSelect(pathA));
      expect(useEditorStore.getState().history).toEqual([external]);
      expect(useEditorStore.getState().historyIndex).toBe(0);
    } finally {
      await unmount();
    }
  });
});

describe('print soft proof and the photo cache', () => {
  it.each([false, true])('caches the editor frame on leaving only when no proof is shown (proof=%s)', async (proof) => {
    const refs = createRefs();
    const image = selectedImage('/proof.arw');
    refs.cachedEditStateRef.current = {
      adjustments: INITIAL_ADJUSTMENTS,
      selectedImage: image,
      finalPreviewUrl: 'blob:frame',
      uncroppedPreviewUrl: null,
      histogram: null,
      waveform: null,
      originalSize: { width: 640, height: 480 },
    };
    useEditorStore.setState({
      selectedImage: image,
      softProof: proof ? { profilePath: '/paper.icc', intent: 'relative', blackPointCompensation: true } : null,
    });
    mockCommand(Invokes.SetCardBrowseRoot, () => {});
    const { navigation, unmount } = await mountNavigation(refs);
    try {
      await act(async () => navigation.handleBackToLibrary());
      expect(globalImageCache.get(image.path)?.finalPreviewUrl).toBe(proof ? undefined : 'blob:frame');
    } finally {
      await unmount();
    }
  });
});

describe('transient card albums', () => {
  it('cancels a pending read-only load when Card mode exits', async () => {
    let resolveImages!: (images: ImageFile[]) => void;
    mockCommand(
      Invokes.GetAlbumImages,
      () =>
        new Promise<ImageFile[]>((resolve) => {
          resolveImages = resolve;
        }),
    );
    mockCommand(Invokes.SetCardBrowseRoot, () => {});
    useLibraryStore.setState({ cardBrowseRoot: '/card' });
    const { navigation, unmount } = await mountNavigation(createRefs());

    try {
      let loading!: Promise<boolean | undefined>;
      await act(async () => {
        loading = navigation.handleSelectAlbum(
          CARD_OPENED_ALBUM_ID,
          'Opened files',
          ['/card/a.raw'],
          true,
          true,
          true,
          '/card',
        );
        await Promise.resolve();
      });
      expect(invoke).toHaveBeenCalledWith(Invokes.GetAlbumImages, {
        paths: ['/card/a.raw'],
        readOnly: true,
      });

      await act(async () => navigation.handleGoHome());
      await waitUntil(() => useLibraryStore.getState().cardBrowseRoot === null);
      await act(async () => {
        resolveImages([]);
        await loading;
      });

      expect(useLibraryStore.getState()).toMatchObject({
        activeAlbumId: null,
        currentFolderPath: null,
        imageList: [],
      });
    } finally {
      await unmount();
    }
  });
});

describe('external file folder context (CLI/Open With and MCP)', () => {
  const file = (path: string) => ({ path, is_raw: true, rating: 2 }) as ImageFile;
  function setup() {
    useSettingsStore.setState({
      appSettings: { rootFolders: ['/configured'], libraryViewMode: LibraryViewMode.Flat } as AppSettings,
    });
    mockCommand(Invokes.GetFolderTree, ({ path } = {}) => ({ path, name: 'Folder', children: [] }));
    mockCommand(Invokes.ReadExifForPaths, () => ({}));
  }
  it('fills a fresh filmstrip from the opened file folder before selecting the photo', async () => {
    setup();
    const files = [file('/photos/a.ARW'), file('/photos/b.ARW')];
    mockCommand(Invokes.ListImagesInDir, () => files);
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleOpenImage('/photos/b.ARW'));
      expect(useLibraryStore.getState()).toMatchObject({
        imageList: files,
        currentFolderPath: '/photos',
        rootPaths: ['/photos'],
        libraryActivePath: '/photos/b.ARW',
      });
      expect(useEditorStore.getState().selectedImage?.path).toBe('/photos/b.ARW');
      expect(useUIStore.getState().activeView).toBe('editor');
      expect(useSettingsStore.getState().appSettings?.rootFolders).toEqual(['/configured']);
    } finally {
      await unmount();
    }
  });
  it('resolves a relative CLI path before loading its sibling filmstrip', async () => {
    setup();
    mockCommand(Invokes.ListImagesInDir, () => [file('/cwd/relative.ARW')]);
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleOpenImage('relative.ARW'));
      expect(useLibraryStore.getState().currentFolderPath).toBe('/cwd');
      expect(useEditorStore.getState().selectedImage?.path).toBe('/cwd/relative.ARW');
    } finally {
      await unmount();
    }
  });
  it('keeps an existing album or recursive context when the requested original or VC is already listed', async () => {
    setup();
    const files = [file('/photos/a.ARW'), file('/other/b.ARW')];
    useLibraryStore.setState({ imageList: files, currentFolderPath: 'album:test', activeAlbumId: 'test' });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleOpenImage('/photos/a.ARW?vc=copy'));
      expect(useLibraryStore.getState()).toMatchObject({
        imageList: files,
        currentFolderPath: 'album:test',
        activeAlbumId: 'test',
      });
      expect(invoke.mock.calls.some(([name]) => name === Invokes.ListImagesInDir)).toBe(false);
    } finally {
      await unmount();
    }
  });
  it('discards an older folder response when another external file opens first', async () => {
    setup();
    let resolveA!: (value: ImageFile[]) => void;
    const pendingA = new Promise<ImageFile[]>((resolve) => {
      resolveA = resolve;
    });
    const filesB = [file('/B/b.ARW')];
    mockCommand(Invokes.ListImagesInDir, ({ path } = {}) => (path === '/A' ? pendingA : filesB));
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      let first!: Promise<void>;
      await act(async () => {
        first = navigation.handleOpenImage('/A/a.ARW');
        await Promise.resolve();
      });
      await act(async () => navigation.handleOpenImage('/B/b.ARW'));
      await act(async () => {
        resolveA([file('/A/a.ARW')]);
        await first;
      });
      expect(useLibraryStore.getState().imageList).toEqual(filesB);
      expect(useLibraryStore.getState().currentFolderPath).toBe('/B');
      expect(useEditorStore.getState().selectedImage?.path).toBe('/B/b.ARW');
    } finally {
      await unmount();
    }
  });
  it('keeps the newest result when two reads of one folder finish out of order', async () => {
    setup();
    mockCommand('cancel_thumbnail_generation', () => undefined);
    mockCommand('start_background_indexing', () => undefined);
    const older = [file('/A/recursive.ARW')];
    const newer = [file('/A/flat.ARW')];
    let resolveOlder!: (value: ImageFile[]) => void;
    let resolveNewer!: (value: ImageFile[]) => void;
    mockCommand(Invokes.ListImagesRecursive, () => new Promise<ImageFile[]>((resolve) => (resolveOlder = resolve)));
    mockCommand(Invokes.ListImagesInDir, () => new Promise<ImageFile[]>((resolve) => (resolveNewer = resolve)));
    useSettingsStore.setState({
      appSettings: { ...useSettingsStore.getState().appSettings!, libraryViewMode: LibraryViewMode.Recursive },
    });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      let first!: Promise<void>;
      await act(async () => {
        first = navigation.handleSelectSubfolder('/A');
        await Promise.resolve();
      });
      useSettingsStore.setState({
        appSettings: { ...useSettingsStore.getState().appSettings!, libraryViewMode: LibraryViewMode.Flat },
      });
      let second!: Promise<void>;
      await act(async () => {
        second = navigation.handleSelectSubfolder('/A');
        await Promise.resolve();
      });
      await act(async () => {
        resolveNewer(newer);
        await second;
      });
      await act(async () => {
        resolveOlder(older);
        await first;
      });
      expect(useLibraryStore.getState().imageList).toEqual(newer);
    } finally {
      await unmount();
    }
  });
  it('keeps a later manual selection when an external folder read completes', async () => {
    setup();
    let resolve!: (value: ImageFile[]) => void;
    mockCommand(
      Invokes.ListImagesInDir,
      () =>
        new Promise<ImageFile[]>((done) => {
          resolve = done;
        }),
    );
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      let pending!: Promise<void>;
      await act(async () => {
        pending = navigation.handleOpenImage('/A/a.ARW');
        await Promise.resolve();
      });
      await act(async () => navigation.handleImageSelect('/B/b.ARW'));
      await act(async () => {
        resolve([file('/A/a.ARW')]);
        await pending;
      });
      expect(useEditorStore.getState().selectedImage?.path).toBe('/B/b.ARW');
      expect(useLibraryStore.getState().imageList).toEqual([]);
    } finally {
      await unmount();
    }
  });
  it('does not leave or weaken read-only card mode for an outside file', async () => {
    setup();
    useLibraryStore.setState({ cardBrowseRoot: '/card', rootPaths: ['/card'] });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await expect(navigation.handleOpenImage('/elsewhere/a.ARW')).rejects.toThrow('read-only card');
      expect(useLibraryStore.getState().cardBrowseRoot).toBe('/card');
      expect(invoke.mock.calls.some(([name]) => name === Invokes.ListImagesInDir)).toBe(false);
    } finally {
      await unmount();
    }
  });
  it('does not let an older same-folder EXIF read remove a newer externally opened photo from the filmstrip', async () => {
    setup();
    useLibraryStore.setState({ sortCriteria: { ...useLibraryStore.getState().sortCriteria, key: 'iso' } });
    const a = file('/A/a.ARW'),
      b = file('/A/b.ARW');
    let listings = 0,
      exifCalls = 0;
    let release!: (v: unknown) => void;
    const pending = new Promise((r) => {
      release = r;
    });
    mockCommand(Invokes.ListImagesInDir, () => (++listings === 1 ? [a] : [a, b]));
    mockCommand(Invokes.ReadExifForPaths, () => (++exifCalls === 1 ? pending : {}));
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      let first!: Promise<void>;
      await act(async () => {
        first = navigation.handleOpenImage(a.path);
      });
      await waitUntil(() => exifCalls === 1);
      await act(async () => navigation.handleOpenImage(b.path));
      expect(useEditorStore.getState().selectedImage?.path).toBe(b.path);
      const latest = useLibraryStore.getState().imageList;
      expect(latest.map((f) => f.path)).toContain(b.path);
      await act(async () => {
        release({});
        await first;
      });
      expect(useLibraryStore.getState().imageList).toBe(latest);
    } finally {
      release({});
      await unmount();
    }
  });
  it('does not replace the filmstrip after a newer manual image choice during external EXIF loading', async () => {
    setup();
    const a = file('/A/a.ARW'),
      b = file('/B/b.ARW');
    const previous = [b];
    useLibraryStore.setState({
      imageList: previous,
      currentFolderPath: '/B',
      sortCriteria: { ...useLibraryStore.getState().sortCriteria, key: 'iso' },
    });
    let release!: (v: unknown) => void,
      started = false;
    const pending = new Promise((r) => {
      release = r;
    });
    mockCommand(Invokes.ListImagesInDir, () => [a]);
    mockCommand(Invokes.ReadExifForPaths, () => {
      started = true;
      return pending;
    });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      let first!: Promise<void>;
      await act(async () => {
        first = navigation.handleOpenImage(a.path);
      });
      await waitUntil(() => started);
      await act(async () => navigation.handleImageSelect(b.path));
      await act(async () => {
        release({});
        await first;
      });
      expect(useEditorStore.getState().selectedImage?.path).toBe(b.path);
      expect(useLibraryStore.getState().imageList).toBe(previous);
    } finally {
      release({});
      await unmount();
    }
  });

  it('checks card boundaries even when an old listed image is outside the card', async () => {
    setup();
    const previous = [file('/outside/a.ARW')];
    useLibraryStore.setState({ cardBrowseRoot: '/card', rootPaths: ['/card'], imageList: previous });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await expect(navigation.handleOpenImage('/outside/a.ARW')).rejects.toThrow('read-only card');
      expect(useLibraryStore.getState().cardBrowseRoot).toBe('/card');
      expect(useEditorStore.getState().selectedImage).toBeNull();
    } finally {
      await unmount();
    }
  });
  it('still fills background EXIF after handing a non-EXIF-sorted folder to the editor', async () => {
    setup();
    const photo = file('/A/a.ARW');
    mockCommand(Invokes.ListImagesInDir, () => [photo]);
    mockCommand(Invokes.ReadExifForPaths, () => ({ [photo.path]: { ISO: '800' } }));
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleOpenImage(photo.path));
      expect(useEditorStore.getState().selectedImage?.path).toBe(photo.path);
      await act(async () => new Promise((resolve) => setTimeout(resolve, 650)));
      expect(useLibraryStore.getState().exifByPath[photo.path]).toEqual({ ISO: '800' });
      expect(useLibraryStore.getState().currentFolderPath).toBe('/A');
      // The backend reads these after the thumbnails of the photos on the screen (#1092).
      expect(invoke).toHaveBeenCalledWith(Invokes.ReadExifForPaths, expect.objectContaining({ background: true }));
    } finally {
      await unmount();
    }
  });

  it('keeps the camera data of a replaced file until its new values are read', async () => {
    setup();
    const path = '/A/a.ARW';
    const original = { ...file(path), modified: 1, size: 100 };
    mockCommand(Invokes.ListImagesInDir, () => [original]);
    mockCommand(Invokes.ReadExifForPaths, () => ({ [path]: { Model: 'before replacement' } }));
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleSelectSubfolder('/A', false, undefined, false, true));
      await act(async () => new Promise((resolve) => setTimeout(resolve, 650)));
      expect(useLibraryStore.getState().exifByPath[path]).toEqual({ Model: 'before replacement' });

      const replacement = { ...original, modified: 2 };
      mockCommand(Invokes.ListImagesInDir, () => [replacement]);
      mockCommand(Invokes.ReadExifForPaths, () => ({ [path]: { Model: 'after replacement' } }));
      await act(async () => navigation.handleSelectSubfolder('/A', false, undefined, false, true));
      expect(useLibraryStore.getState().exifByPath[path]).toEqual({ Model: 'before replacement' });
      await act(async () => new Promise((resolve) => setTimeout(resolve, 650)));
      expect(useLibraryStore.getState().exifByPath[path]).toEqual({ Model: 'after replacement' });
    } finally {
      await unmount();
    }
  });

  describe('a folder sorted by camera data that is read again', () => {
    const [a, b] = [file('/A/a.ARW'), file('/A/b.ARW')].map((image) => ({ ...image, modified: 1, size: 100 }));
    const sortValues = (iso: number) => [null, iso, null, null, null] as unknown as ExifSortValues;
    const isoOf = (path: string) => {
      const { exifByPath, exifSortValues } = useLibraryStore.getState();
      return [exifByPath[path]?.ISO, exifSortValues[path]?.[1]];
    };
    /** Starts to read the folder, in which `a` was replaced, and stops before the camera data arrives. */
    const readAgain = async () => {
      setup();
      const sorted = { ...useLibraryStore.getState().sortCriteria, key: 'iso' };
      useLibraryStore.setState({
        sortCriteria: sorted,
        imageList: [a, b],
        exifByPath: { [a.path]: { ISO: '100' }, [b.path]: { ISO: '200' } },
        exifSortValues: { [a.path]: sortValues(100), [b.path]: sortValues(200) },
      });
      mockCommand(Invokes.ListImagesInDir, () => [{ ...a, modified: 2 }, b]);
      const sortReads: unknown[] = [];
      mockCommand(Invokes.ReadSortValues, ({ paths } = {}) => {
        sortReads.push(paths);
        return (paths as string[]).map(() => sortValues(800));
      });
      let answer!: (exif: unknown) => void;
      mockCommand(Invokes.ReadExifForPaths, () => new Promise((resolve) => (answer = resolve)));
      const { navigation, unmount } = await mountNavigation(createRefs());
      let reading!: Promise<unknown>;
      await act(async () => {
        reading = navigation.handleSelectSubfolder('/A', false, undefined, false, true) as Promise<unknown>;
        await vi.waitFor(() => expect(answer).toBeDefined());
      });
      const finish = (exif: unknown) => act(async () => (answer(exif), void (await reading)));
      return { finish, unmount, sortReads };
    };

    it('keeps a replaced photo in its place until the new values are there', async () => {
      const { finish, unmount, sortReads } = await readAgain();
      try {
        expect(isoOf(a.path)).toEqual(['100', 100]);
        await finish({ [a.path]: { ISO: '800' }, [b.path]: { ISO: '200' } });
        expect(isoOf(a.path)).toEqual(['800', 800]);
        expect(isoOf(b.path)).toEqual(['200', 200]);
        expect(sortReads).toEqual([[a.path]]);
      } finally {
        await unmount();
      }
    });

    it('does not put the values from before an edit or a rename back at its end', async () => {
      const { finish, unmount } = await readAgain();
      try {
        mockCommand(Invokes.ReadExifForPaths, () => ({ [b.path]: { ISO: '6400' } }));
        mockCommand(Invokes.ReadSortValues, () => [sortValues(6400)]);
        await act(async () => reloadExif([b.path]));
        expect(isoOf(b.path)).toEqual(['6400', 6400]);
        forgetNames([a.path]);
        await finish({ [a.path]: { ISO: '100' }, [b.path]: { ISO: '200' } });
        expect(isoOf(b.path)).toEqual(['6400', 6400]);
        expect(isoOf(a.path)).toEqual([undefined, undefined]);
      } finally {
        await unmount();
      }
    });
  });

  it('shows the camera data of a folder also when its last part cannot be read (#1288)', async () => {
    setup();
    const files = Array.from({ length: 1501 }, (_, i) => file(`/A/${i}.ARW`));
    mockCommand(Invokes.ListImagesInDir, () => files);
    const asked: unknown[] = [];
    mockCommand(Invokes.ReadExifForPaths, ({ paths, fields } = {}) => {
      asked.push(fields);
      if ((paths as string[]).length === 1) throw new Error('unreadable');
      return Object.fromEntries((paths as string[]).map((path) => [path, { ISO: '800' }]));
    });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleOpenImage('/A/0.ARW'));
      await act(async () => vi.waitFor(() => expect(asked).toHaveLength(7), 3000));
      await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
      expect(Object.keys(useLibraryStore.getState().exifByPath)).toHaveLength(1500);
      expect(asked[0]).toEqual(expect.arrayContaining(['DateTimeOriginal', 'LensModel']));
      expect(asked[0]).not.toContain('GPSLatitude');
    } finally {
      await unmount();
    }
  });

  it('saves an unqueued edit when switching photos before the 50 ms idle timer fires', async () => {
    const pathA = '/photos/edited.NEF';
    const pathB = '/photos/next.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const edited = { ...INITIAL_ADJUSTMENTS, exposure: 0.85 };
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
    mockCommand('is_image_cached', () => false);

    useEditorStore.setState({ selectedImage: selectedImage(pathA), adjustments: initial });
    useEditorStore.setState({ adjustments: edited });

    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(pathB));
      await waitForPendingEditorSaves();

      const saves = invoke.mock.calls.filter(([name]) => name === Invokes.SaveMetadataAndUpdateThumbnail);
      expect(saves).toEqual([[Invokes.SaveMetadataAndUpdateThumbnail, { path: pathA, adjustments: edited }]]);
    } finally {
      debouncedSave.cancel();
      await unmount();
    }
  });

  it('flushes an edit that lands while handleImageSelect awaits the backend cache check', async () => {
    const pathA = '/photos/mid-switch-a.NEF';
    const pathB = '/photos/mid-switch-b.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const midSwitchEdit = { ...INITIAL_ADJUSTMENTS, contrast: 33 };

    let resolveCached!: (cached: boolean) => void;
    mockCommand(
      'is_image_cached',
      () =>
        new Promise<boolean>((resolve) => {
          resolveCached = resolve;
        }),
    );
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);

    useUIStore.setState({ activeView: 'editor' });
    useEditorStore.setState({
      selectedImage: selectedImage(pathA),
      adjustments: initial,
      wgpuPhase: 'live',
    });

    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      const switching = navigation.handleImageSelect(pathB);
      // Edit photo A while handleImageSelect is awaiting is_image_cached.
      useEditorStore.setState({ adjustments: midSwitchEdit });
      await act(async () => {
        resolveCached(false);
        await switching;
      });
      await waitForPendingEditorSaves();

      const saves = invoke.mock.calls.filter(([name]) => name === Invokes.SaveMetadataAndUpdateThumbnail);
      expect(saves).toEqual([[Invokes.SaveMetadataAndUpdateThumbnail, { path: pathA, adjustments: midSwitchEdit }]]);
    } finally {
      debouncedSave.cancel();
      await unmount();
    }
  });
});

describe('culling browse', () => {
  const pathA = '/photos/cull-a.NEF';
  const pathB = '/photos/cull-b.NEF';

  function setupCulling() {
    useSettingsStore.setState({ appSettings: { libraryDisplayMode: LibraryDisplayMode.Cull } as AppSettings });
    mockCommand('is_image_cached', () => false);
    mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480 }));
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { is_null: true } }));
  }

  it('keeps arrow selection out of the editor session until a photo is opened for editing', async () => {
    setupCulling();
    useLibraryStore.setState({ isViewLoading: true });
    useEditorStore.setState({ selectedImage: { ...selectedImage(pathA), isReady: false } });
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      invoke.mockClear();
      await act(async () => navigation.handleImageSelect(pathB, false));

      expect(useEditorStore.getState().selectedImage).toBeNull();
      expect(useLibraryStore.getState().isViewLoading).toBe(false);
      expect(invoke).not.toHaveBeenCalledWith(Invokes.LoadImage, expect.anything());

      await act(async () => navigation.handleImageSelect(pathB, true));
      expect(useEditorStore.getState().selectedImage?.path).toBe(pathB);
      expect(useUIStore.getState().activeView).toBe('editor');
    } finally {
      await unmount();
    }
  });

  it('loads the active photo when culling is left for the grid', async () => {
    setupCulling();
    useLibraryStore.setState({ libraryActivePath: pathB, multiSelectedPaths: [pathB] });
    const { unmount } = await mountNavigation(createRefs());
    try {
      expect(useEditorStore.getState().selectedImage).toBeNull();
      await act(async () =>
        useSettingsStore.setState({ appSettings: { libraryDisplayMode: LibraryDisplayMode.Grid } as AppSettings }),
      );
      await waitUntil(() => useEditorStore.getState().selectedImage?.path === pathB);
      expect(useUIStore.getState().activeView).toBe('library');
    } finally {
      await unmount();
    }
  });
});

describe('useAppNavigation cache-hit saved History reload', () => {
  it('loads saved History when reopening a cached photo so subsequent saves include History', async () => {
    const pathA = '/photos/a.NEF';
    const pathB = '/photos/b.NEF';
    const step1 = { ...INITIAL_ADJUSTMENTS };
    const step2 = { ...INITIAL_ADJUSTMENTS, exposure: 0.75 };
    const savedA: SavedHistory = {
      version: 1,
      currentStepId: 'a-2',
      compactedSteps: 2,
      steps: [
        { id: 'a-1', label: 'Initial state', actor: 'system', timestamp: 1, changedKeys: [], adjustments: step1 },
        { id: 'a-2', label: 'Exposure', actor: 'user', timestamp: 2, changedKeys: ['exposure'], adjustments: step2 },
      ],
      snapshots: [{ id: 'snap-a', name: 'Look A', createdAt: 3, adjustments: step2 }],
    };

    mockCommand('is_image_cached', () => false);
    mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480, load_generation: 1 }));
    mockCommand(Invokes.LoadMetadata, ({ path } = {}) => ({
      adjustments: path === pathA ? step2 : INITIAL_ADJUSTMENTS,
    }));
    mockCommand(Invokes.ReadEditHistory, ({ path } = {}) => ({
      history: path === pathA ? savedA : null,
      warning: null,
      writable: true,
    }));
    mockCommand(Invokes.SaveMetadataAndEditHistory, ({ adjustments } = {}) => ({
      history: null,
      adjustments,
      historyWarning: null,
    }));

    // 1. Cold-load A through the loader path.
    useEditorStore.setState({ selectedImage: selectedImage(pathA), adjustments: step2 });
    useEditorStore.getState().resetHistory(step2, pathA);
    await loadSavedHistory(pathA);
    expect(useSavedHistoryStore.getState().path).toBe(pathA);

    const refs = createRefs();
    refs.cachedEditStateRef.current = {
      adjustments: step2,
      finalPreviewUrl: null,
      histogram: null,
      originalSize: { width: 640, height: 480 },
      selectedImage: selectedImage(pathA),
      uncroppedPreviewUrl: null,
      waveform: null,
    };

    const { navigation, unmount } = await mountNavigation(refs);
    try {
      // 2. Select B (stashes A's history and caches A; simulate B loading its own saved history).
      await act(async () => navigation.handleImageSelect(pathB));
      useEditorStore.setState({ selectedImage: selectedImage(pathB), adjustments: INITIAL_ADJUSTMENTS });
      useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, pathB);
      await loadSavedHistory(pathB);
      expect(useSavedHistoryStore.getState().path).toBe(pathB);

      // 3. Reopen A through the cache-hit path.
      await act(async () => navigation.handleImageSelect(pathA));
      await waitUntil(() => useSavedHistoryStore.getState().path === pathA && useSavedHistoryStore.getState().writable);

      expect(useSavedHistoryStore.getState()).toMatchObject({
        path: pathA,
        writable: true,
        compacted: 2,
        stepIds: ['a-1', 'a-2'],
        snapshots: savedA.snapshots,
      });

      // 4. Edit A and save: must use save_metadata_and_edit_history with prior steps preserved.
      const step3 = { ...step2, contrast: 20 };
      useEditorStore.getState().pushHistory(step3);
      useEditorStore.getState().setEditor({ adjustments: step3 });
      await editorDraftWrite(pathA, step3)();

      const historySaves = invoke.mock.calls.filter(([name]) => name === Invokes.SaveMetadataAndEditHistory);
      expect(historySaves).toHaveLength(1);
      const savedReq = (historySaves[0][1] as { history: SavedHistory }).history;
      expect(savedReq.compactedSteps).toBe(2);
      expect(savedReq.steps.map((step) => step.id).slice(0, 2)).toEqual(['a-1', 'a-2']);
      expect(savedReq.steps).toHaveLength(3);
    } finally {
      await unmount();
    }
  });

  it('reloads saved History after background LoadMetadata updates stale cached adjustments', async () => {
    const pathA = '/photos/stale-cache.NEF';
    const staleCached = { ...INITIAL_ADJUSTMENTS, exposure: 0.25 };
    const freshDisk = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };
    const diskHistory: SavedHistory = {
      version: 1,
      currentStepId: 'disk-2',
      compactedSteps: 1,
      steps: [
        {
          id: 'disk-1',
          label: 'Initial state',
          actor: 'system',
          timestamp: 1,
          changedKeys: [],
          adjustments: INITIAL_ADJUSTMENTS,
        },
        {
          id: 'disk-2',
          label: 'Paste (Library)',
          actor: 'user',
          timestamp: 2,
          changedKeys: ['exposure'],
          adjustments: freshDisk,
        },
      ],
      snapshots: [],
    };

    globalImageCache.set(pathA, {
      adjustments: staleCached,
      histogram: null,
      waveform: null,
      finalPreviewUrl: null,
      uncroppedPreviewUrl: null,
      selectedImage: selectedImage(pathA),
      originalSize: { width: 640, height: 480 },
    });

    let resolveMetadata!: (meta: unknown) => void;
    const pendingMetadata = new Promise((resolve) => {
      resolveMetadata = resolve;
    });
    mockCommand('is_image_cached', () => false);
    mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480, load_generation: 1 }));
    mockCommand(Invokes.LoadMetadata, () => pendingMetadata);
    mockCommand(Invokes.ReadEditHistory, () => ({ history: diskHistory, warning: null, writable: true }));
    mockCommand(Invokes.SaveMetadataAndEditHistory, ({ adjustments } = {}) => ({
      history: null,
      adjustments,
      historyWarning: null,
    }));

    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      await waitUntil(
        () => useSavedHistoryStore.getState().path === pathA && useSavedHistoryStore.getState().warning !== null,
      );
      // Before LoadMetadata finishes, cached adjustments do not match diskHistory's current step,
      // so History stays read-only instead of writable with empty stepIds.
      expect(useEditorStore.getState().history).toHaveLength(1);
      expect(useSavedHistoryStore.getState().writable).toBe(false);

      // Background LoadMetadata finishes with freshDisk -> reloads History and restores both disk steps.
      await act(async () => {
        resolveMetadata({ adjustments: freshDisk });
        await pendingMetadata;
      });
      await waitUntil(() => useEditorStore.getState().history.length === 2);

      expect(useSavedHistoryStore.getState()).toMatchObject({
        path: pathA,
        writable: true,
        compacted: 1,
        stepIds: ['disk-1', 'disk-2'],
      });

      const next = { ...freshDisk, contrast: 15 };
      useEditorStore.getState().pushHistory(next);
      useEditorStore.getState().setEditor({ adjustments: next });
      await editorDraftWrite(pathA, next)();

      const historySaves = invoke.mock.calls.filter(([name]) => name === Invokes.SaveMetadataAndEditHistory);
      expect(historySaves).toHaveLength(1);
      expect((historySaves[0][1] as { history: SavedHistory }).history.steps).toHaveLength(3);
    } finally {
      await unmount();
    }
  });

  // #1193: the picture on screen came from the cache, and the photo or its edits can't be read any more.
  it('opens a cached photo from the file again when it can not be loaded, unless it has an unsaved edit', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    for (const isEdited of [false, true]) {
      const path = `/photos/away-${isEdited}.NEF`;
      cacheImage(path);
      let fail: ((error: Error) => void) | undefined;
      mockCommand('is_image_cached', () => false);
      mockCommand(Invokes.LoadImage, () => new Promise((_, reject) => (fail = reject)));
      mockCommand(Invokes.LoadMetadata, () => new Promise(() => {}));
      const { navigation, unmount } = await mountNavigation(createRefs());
      try {
        await act(async () => navigation.handleImageSelect(path));
        await waitUntil(() => !!fail);
        if (isEdited) useEditorStore.getState().setEditor({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } });
        await act(async () => fail!(new Error('the drive did not answer')));
        expect(useEditorStore.getState().selectedImage).toMatchObject({ path, isReady: isEdited });
      } finally {
        await unmount();
      }
    }
  });

  it('waits for a running rename before it opens a cached photo from the file again', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const path = '/photos/old-name.NEF';
    const renamed = '/photos/new-name.NEF';
    cacheImage(path);
    let fail: ((error: Error) => void) | undefined;
    mockCommand('is_image_cached', () => false);
    mockCommand(Invokes.LoadImage, () => new Promise((_, reject) => (fail = reject)));
    mockCommand(Invokes.LoadMetadata, () => new Promise(() => {}));
    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(path));
      await waitUntil(() => !!fail);
      const { release } = holdPhotoWrites((name) => name === path, [path]);
      await act(async () => fail!(new Error('no such file')));
      expect(useEditorStore.getState().selectedImage).toMatchObject({ path, isReady: true });
      await act(async () => {
        useEditorStore.setState((state) => ({ selectedImage: { ...state.selectedImage!, path: renamed } }));
        release((name) => (name === path ? renamed : name), [renamed]);
      });
      expect(useEditorStore.getState().selectedImage).toMatchObject({ path: renamed, isReady: true });
    } finally {
      await unmount();
    }
  });

  it('keeps edits made while a cached metadata reload is pending', async () => {
    const pathA = '/photos/cache-edit-race.NEF';
    const cached = { ...INITIAL_ADJUSTMENTS, exposure: 0.25 };
    const freshDisk = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };
    globalImageCache.set(pathA, {
      adjustments: cached,
      histogram: null,
      waveform: null,
      finalPreviewUrl: null,
      uncroppedPreviewUrl: null,
      selectedImage: selectedImage(pathA),
      originalSize: { width: 640, height: 480 },
    });
    let resolveMetadata!: (meta: unknown) => void;
    const pendingMetadata = new Promise((resolve) => {
      resolveMetadata = resolve;
    });
    mockCommand('is_image_cached', () => false);
    mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480, load_generation: 1 }));
    mockCommand(Invokes.LoadMetadata, () => pendingMetadata);
    mockCommand(Invokes.ReadEditHistory, () => ({ history: null, warning: null, writable: true }));

    const { navigation, unmount } = await mountNavigation(createRefs());
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      const edited = { ...cached, contrast: 42 };
      await act(async () => useEditorStore.getState().setEditor({ adjustments: edited }));
      await act(async () => {
        resolveMetadata({ adjustments: freshDisk });
        await pendingMetadata;
      });
      await waitUntil(() => invoke.mock.calls.some(([name]) => name === Invokes.LoadMetadata));
      expect(useEditorStore.getState().adjustments).toBe(edited);
      expect(useEditorStore.getState().history).toEqual([cached]);
    } finally {
      await unmount();
    }
  });

  it('does not queue or flush a stale cached recipe when loadSavedHistory publishes snapshots and writable', async () => {
    const pathA = '/photos/stale-sync-a.NEF';
    const pathB = '/photos/stale-sync-b.NEF';
    const staleCached = { ...INITIAL_ADJUSTMENTS, exposure: 0.1 };
    const newerDisk = { ...INITIAL_ADJUSTMENTS, exposure: 1.8 };
    const diskHistory: SavedHistory = {
      version: 1,
      currentStepId: 'disk-2',
      compactedSteps: 0,
      steps: [
        {
          id: 'disk-1',
          label: 'Initial state',
          actor: 'system',
          timestamp: 1,
          changedKeys: [],
          adjustments: INITIAL_ADJUSTMENTS,
        },
        {
          id: 'disk-2',
          label: 'Exposure',
          actor: 'user',
          timestamp: 2,
          changedKeys: ['exposure'],
          adjustments: newerDisk,
        },
      ],
      snapshots: [{ id: 'snap-1', name: 'Disk Look', createdAt: 3, adjustments: newerDisk }],
    };

    globalImageCache.set(pathA, {
      adjustments: staleCached,
      histogram: null,
      waveform: null,
      finalPreviewUrl: null,
      uncroppedPreviewUrl: null,
      selectedImage: selectedImage(pathA),
      originalSize: { width: 640, height: 480 },
    });

    mockCommand('is_image_cached', () => false);
    mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480, load_generation: 1 }));
    // Keep LoadMetadata pending so we reproduce switching away before metadata refresh completes.
    mockCommand(Invokes.LoadMetadata, () => new Promise(() => {}));
    mockCommand(Invokes.ReadEditHistory, ({ path } = {}) => ({
      history: path === pathA ? diskHistory : null,
      warning: null,
      writable: true,
    }));
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
    mockCommand(Invokes.SaveMetadataAndEditHistory, ({ adjustments } = {}) => ({
      history: null,
      adjustments,
      historyWarning: null,
    }));

    let navigation!: ReturnType<typeof useAppNavigation>;
    function HarnessWithSync() {
      useSavedHistorySync();
      navigation = useAppNavigation({ clearThumbnailQueue: () => {}, refs: createRefs() });
      return null;
    }
    const root = createRoot(document.createElement('div'));
    await act(async () => root.render(createElement(HarnessWithSync)));
    try {
      await act(async () => navigation.handleImageSelect(pathA));
      await waitUntil(
        () => useSavedHistoryStore.getState().path === pathA && useSavedHistoryStore.getState().snapshots.length === 1,
      );
      expect(useSavedHistoryStore.getState().writable).toBe(false);

      // Switch to B while LoadMetadata for A is still pending: A must not be written!
      await act(async () => navigation.handleImageSelect(pathB));
      await waitForPendingEditorSaves();

      const writes = invoke.mock.calls.filter(
        ([name]) => name === Invokes.SaveMetadataAndUpdateThumbnail || name === Invokes.SaveMetadataAndEditHistory,
      );
      expect(writes).toEqual([]);
    } finally {
      debouncedSave.cancel();
      await act(async () => root.unmount());
    }
  });

  it.each([false, true])(
    'keeps stale cache History read-only (metadata returns during drag: %s)',
    async (metadataDuringDrag) => {
      const pathA = '/photos/stale-quick-edit.NEF';
      const staleCached = { ...INITIAL_ADJUSTMENTS, exposure: 0.1 };
      const newerDisk = { ...INITIAL_ADJUSTMENTS, exposure: 1.8 };
      const diskHistory: SavedHistory = {
        version: 1,
        currentStepId: 'd2',
        compactedSteps: 0,
        steps: [
          {
            id: 'd1',
            label: 'Initial state',
            actor: 'system',
            timestamp: 1,
            changedKeys: [],
            adjustments: INITIAL_ADJUSTMENTS,
          },
          {
            id: 'd2',
            label: 'Exposure',
            actor: 'user',
            timestamp: 2,
            changedKeys: ['exposure'],
            adjustments: newerDisk,
          },
        ],
        snapshots: [{ id: 'snap-1', name: 'Disk Look', createdAt: 3, adjustments: newerDisk }],
      };

      globalImageCache.set(pathA, {
        adjustments: staleCached,
        histogram: null,
        waveform: null,
        finalPreviewUrl: null,
        uncroppedPreviewUrl: null,
        selectedImage: selectedImage(pathA),
        originalSize: { width: 640, height: 480 },
      });

      mockCommand('is_image_cached', () => false);
      mockCommand(Invokes.LoadImage, () => ({ width: 640, height: 480, load_generation: 1 }));
      const metadata = Promise.withResolvers<{ adjustments: typeof newerDisk }>();
      const history = Promise.withResolvers<{ history: SavedHistory; warning: null; writable: boolean }>();
      mockCommand(Invokes.LoadMetadata, () => metadata.promise);
      mockCommand(Invokes.ReadEditHistory, () => history.promise);
      mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
      mockCommand(Invokes.SaveMetadataAndEditHistory, ({ adjustments } = {}) => ({
        history: null,
        adjustments,
        historyWarning: null,
      }));

      const { navigation, unmount } = await mountNavigation(createRefs());
      try {
        await act(async () => navigation.handleImageSelect(pathA));
        if (metadataDuringDrag) {
          useEditorStore.getState().setEditor({ isSliderDragging: true });
          await act(async () => metadata.resolve({ adjustments: newerDisk }));
        }
        await act(async () => history.resolve({ history: diskHistory, warning: null, writable: true }));
        await waitUntil(
          () =>
            useSavedHistoryStore.getState().path === pathA && useSavedHistoryStore.getState().snapshots.length === 1,
        );

        // Stale one-step cache against newer disk steps d1, d2 must stay read-only, not writable with stepIds: [].
        expect(useSavedHistoryStore.getState()).toMatchObject({
          path: pathA,
          writable: false,
          stepIds: [],
          snapshots: diskHistory.snapshots,
        });

        // Making one quick edit while LoadMetadata is still pending must not overwrite .rrhistory and drop d1, d2.
        const quickEdit = { ...staleCached, contrast: 22 };
        useEditorStore.getState().pushHistory(quickEdit);
        useEditorStore.getState().setEditor({ adjustments: quickEdit });
        await editorDraftWrite(pathA, quickEdit)();

        expect(invoke).not.toHaveBeenCalledWith(Invokes.SaveMetadataAndEditHistory, expect.anything());
        expect(invoke).toHaveBeenCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
          path: pathA,
          adjustments: quickEdit,
        });
      } finally {
        useEditorStore.getState().setEditor({ isSliderDragging: false });
        await unmount();
      }
    },
  );
});

function setWorkspaceView(activeView: 'library' | 'editor') {
  const layout = createLightroomWorkspace(initialUiState);
  useUIStore.setState({
    ...layout,
    activeView,
    panelLayout: { ...layout.panelLayout, bottom: layout.panelLayout.bottom ?? [] },
    activePanels: { ...layout.activePanels, bottom: layout.activePanels.bottom ?? null },
    panelSwitcherPlacement: {
      ...layout.panelSwitcherPlacement,
      bottom: layout.panelSwitcherPlacement.bottom ?? 'top',
    },
  });
}

describe('workspace module panel routing', () => {
  it.each(['rapidroom', 'lightroom'] as const)(
    'selects the Library module panel only in %s mode',
    async (workspace) => {
      const image = selectedImage('/photos/current.NEF');
      const before = { ...INITIAL_ADJUSTMENTS, exposure: 0.4 };
      useEditorStore.setState({ selectedImage: image, adjustments: before });
      useLibraryStore.setState({ imageList: [{ path: image.path } as ImageFile] });
      useSettingsStore.setState({
        appSettings: { ...initialSettingsState.appSettings, workspacePreset: workspace } as AppSettings,
      });
      setWorkspaceView('editor');
      useUIStore.getState().setPanel(Panel.Metadata);
      const { navigation, unmount } = await mountNavigation(createRefs());
      try {
        await act(async () => navigation.handleBackToLibrary());
        expect(useUIStore.getState().activeView).toBe('library');
        expect(useUIStore.getState().activePanels.rightTop).toBe(
          workspace === 'lightroom' ? Panel.Adjustments : Panel.Metadata,
        );
        expect(useEditorStore.getState().adjustments).toEqual(before);
        expect(useLibraryStore.getState().libraryActivePath).toBe(image.path);
      } finally {
        await unmount();
      }
    },
  );
  it.each(['rapidroom', 'lightroom'] as const)(
    'selects the Develop module panel only in %s mode, including the same photo',
    async (workspace) => {
      const image = selectedImage('/photos/current.NEF');
      const before = { ...INITIAL_ADJUSTMENTS, exposure: 0.4 };
      useEditorStore.setState({ selectedImage: image, adjustments: before });
      useSettingsStore.setState({
        appSettings: { ...initialSettingsState.appSettings, workspacePreset: workspace } as AppSettings,
      });
      setWorkspaceView('library');
      useUIStore.getState().setPanel(Panel.Metadata);
      const { navigation, unmount } = await mountNavigation(createRefs());
      try {
        await act(async () => navigation.handleImageSelect(image.path, true));
        expect(useUIStore.getState().activeView).toBe('editor');
        expect(useUIStore.getState().activePanels.rightTop).toBe(
          workspace === 'lightroom' ? Panel.Adjustments : Panel.Metadata,
        );
        expect(useEditorStore.getState().adjustments).toEqual(before);
      } finally {
        await unmount();
      }
    },
  );
});

describe('smart album scopes', () => {
  const smartFixture = (scopePath: string): SmartAlbum => ({
    type: 'smart',
    id: 'smart-offline',
    name: 'Saved rules',
    rules: {
      version: 1,
      scope: { type: 'folder', path: scopePath },
      filter: { colors: [], rating: 4, ratingOperator: 'gte', rawStatus: RawStatus.All },
      search: { tags: ['iso>=1600'], text: '', mode: 'AND' },
      sort: { key: 'iso', order: 'desc' },
      grouping: 'raw',
    },
  });

  function setup(album: SmartAlbum) {
    invoke.mockClear();
    useLibraryStore.setState({
      albumTree: [album],
      activeAlbumId: null,
      currentFolderPath: '/photos',
      rootPaths: ['/photos'],
    });
    useSettingsStore.setState({ appSettings: { grouping: 'off' } as AppSettings });
    mockCommand('cancel_thumbnail_generation', () => {});
    mockCommand(Invokes.SaveSettings, () => {});
  }

  it('reports an unavailable folder instead of showing a successful empty album', async () => {
    const album = smartFixture('/offline/trip');
    setup(album);
    mockCommand(Invokes.ListSmartAlbumImages, () => {
      throw new Error('folder does not exist');
    });
    const { navigation, unmount } = await mountNavigation(createRefs());

    try {
      let result: boolean | undefined;
      await act(async () => {
        result = await navigation.handleSelectAlbum(album.id, album.name, []);
      });

      expect(result).toBe(false);
      expect(invoke).toHaveBeenCalledWith(Invokes.ListSmartAlbumImages, {
        path: '/offline/trip',
        recursive: true,
      });
      expect(useLibraryStore.getState()).toMatchObject({
        activeAlbumId: album.id,
        currentFolderPath: 'Album: Saved rules',
        smartAlbumError: 'folderUnavailable',
        imageList: [],
        isViewLoading: false,
      });
      expect(invoke.mock.calls.some(([command]) => command === Invokes.GetAlbumImages)).toBe(false);
    } finally {
      await unmount();
    }
  });

  it('ignores a late listing failure after another folder was opened', async () => {
    const album = smartFixture('/offline/trip');
    setup(album);
    let fail!: () => void;
    mockCommand(
      Invokes.ListSmartAlbumImages,
      () =>
        new Promise((_, reject) => {
          fail = () => reject(new Error('folder does not exist'));
        }),
    );
    const { navigation, unmount } = await mountNavigation(createRefs());

    try {
      let pending!: Promise<boolean | undefined>;
      await act(async () => {
        pending = navigation.handleSelectAlbum(album.id, album.name, []);
      });
      useLibraryStore.setState({
        currentFolderPath: '/other',
        activeAlbumId: null,
        imageList: [{ path: '/other/a.jpg' } as ImageFile],
        smartAlbumError: null,
      });
      await act(async () => {
        fail();
        await pending;
      });

      expect(useLibraryStore.getState().imageList).toHaveLength(1);
      expect(useLibraryStore.getState().smartAlbumError).toBeNull();
    } finally {
      await unmount();
    }
  });

  it('loads the recursive scope and applies the saved rules', async () => {
    const album = smartFixture('/photos/trip');
    setup(album);
    const files: ImageFile[] = [
      { path: '/photos/trip/high.raw', rating: 5, iso: 3200 },
      { path: '/photos/trip/low.raw', rating: 1, iso: 100 },
    ].map(({ path, rating, iso }) => ({
      exif: { PhotographicSensitivity: String(iso) },
      flag: null,
      group_id: null,
      is_cloud_placeholder: false,
      is_edited: false,
      is_raw: true,
      is_virtual_copy: false,
      is_video: false,
      modified: 0,
      path,
      rating,
      tags: [],
    }));
    mockCommand(Invokes.ListSmartAlbumImages, () => files);
    mockCommand(Invokes.ReadExifForPaths, () => ({}));
    const { navigation, unmount } = await mountNavigation(createRefs());

    try {
      let result: boolean | undefined;
      await act(async () => {
        result = await navigation.handleSelectAlbum(album.id, album.name, []);
      });

      expect(result).toBe(true);
      expect(invoke).toHaveBeenCalledWith(Invokes.ListSmartAlbumImages, {
        path: '/photos/trip',
        recursive: true,
      });
      expect(useLibraryStore.getState()).toMatchObject({
        activeAlbumId: album.id,
        smartAlbumError: null,
        smartAlbumGrouping: 'raw',
        imageList: files,
        filterCriteria: { rating: 0 },
        searchCriteria: { tags: ['iso>=1600', 'rating>=4'], mode: 'AND' },
        sortCriteria: { key: 'iso', order: 'desc' },
      });
      expect(useSettingsStore.getState().appSettings?.grouping).toBe('off');
      expect(invoke.mock.calls.some(([command]) => command === Invokes.SaveSettings)).toBe(false);
    } finally {
      await unmount();
    }
  });

  it('uses a flat listing when the saved folder scope is not recursive', async () => {
    const album = smartFixture('/photos/trip');
    album.rules.scope.recursive = false;
    setup(album);
    mockCommand(Invokes.ListSmartAlbumImages, () => []);
    const { navigation, unmount } = await mountNavigation(createRefs());

    try {
      await act(async () => navigation.handleSelectAlbum(album.id, album.name, []));

      expect(invoke).toHaveBeenCalledWith(Invokes.ListSmartAlbumImages, {
        path: '/photos/trip',
        recursive: false,
      });
    } finally {
      await unmount();
    }
  });

  it('keeps unsaved view tweaks when refreshing a smart album', async () => {
    const album = smartFixture('/photos/trip');
    setup(album);
    mockCommand(Invokes.ListSmartAlbumImages, () => []);
    const { navigation, unmount } = await mountNavigation(createRefs());

    try {
      await act(async () => navigation.handleSelectAlbum(album.id, album.name, []));
      useLibraryStore.getState().setFilterCriteria({ rating: 2, colors: ['blue'] });
      useLibraryStore.getState().setSearchCriteria({ text: 'unsaved search' });
      useLibraryStore.getState().setSortCriteria({ key: 'name', order: 'asc' });
      useLibraryStore.setState({ smartAlbumGrouping: 'jpeg' });

      await act(async () =>
        navigation.handleSelectAlbum(album.id, album.name, [], true, false, false, undefined, true),
      );

      expect(useLibraryStore.getState()).toMatchObject({
        filterCriteria: { rating: 2, colors: ['blue'] },
        searchCriteria: { text: 'unsaved search' },
        sortCriteria: { key: 'name', order: 'asc' },
        smartAlbumGrouping: 'jpeg',
      });
      expect(useSettingsStore.getState().appSettings?.grouping).toBe('off');
    } finally {
      await unmount();
    }
  });
});

it('Back to the review results lists renamed photos under their new names', async () => {
  const listed: unknown[] = [];
  mockCommand(Invokes.GetAlbumImages, ({ paths } = {}) => {
    listed.push(paths);
    return [];
  });
  const paths = ['/p/a', '/p/b'];
  useReviewStore.setState({ groups: { duplicates: [{ reason: 'capture', paths }], culling: null } });
  const { navigation, unmount } = await mountNavigation(createRefs());
  try {
    await act(async () => void (await navigation.handleSelectAlbum(reviewViewId('duplicates'), 'Duplicates', paths)));
    await act(async () => void (await navigation.handleSelectAlbum('other', 'Other', ['/p/c'])));
    followReviewPaths((path) => (path === '/p/a' ? '/p/x' : path));
    await act(async () => navigation.handleNavBack());
    await waitUntil(() => listed.length === 3);
    expect(listed[2]).toEqual(['/p/x', '/p/b']);
  } finally {
    await unmount();
    useReviewStore.setState({ groups: { duplicates: null, culling: null } });
  }
});
