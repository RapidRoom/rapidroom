// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { emit, invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { Album, AlbumItem } from '../types/library';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { JobKind } from '../store/useProcessStore';
import { transferFiles, useFileOperations } from './useFileOperations';
import { DEFAULT_RENAME_OPTIONS } from '../utils/batchRename';
import { useLibraryActions } from './useLibraryActions';
import { useRapidRoomListeners } from './useRapidRoomListeners';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

vi.mock('i18next', () => ({
  default: { t: (key: string) => key },
}));

vi.mock('react-toastify', () => ({
  toast: {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement | undefined;

const makeAlbum = (images: string[], name = 'Best'): Album => ({
  type: 'album',
  id: 'album-1',
  name,
  images,
});

beforeEach(() => {
  resetTauriMock();
  useLibraryStore.setState({
    albumTree: [makeAlbum(['/p/IMG_1.ARW'])],
    activeAlbumId: 'album-1',
    currentFolderPath: 'Album: Best',
    imageList: [],
    libraryActivePath: '/p/IMG_1.ARW',
    multiSelectedPaths: ['/p/IMG_1.ARW'],
  });
  useUIStore.setState({
    albumActionTarget: 'album-1',
    renameTargetPaths: ['/p/IMG_1.ARW'],
  });
});

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount());
    root = undefined;
  }
  container?.remove();
  container = undefined;
});

function mountHooks() {
  let fileOps!: ReturnType<typeof useFileOperations>;
  let libraryActions!: ReturnType<typeof useLibraryActions>;
  const refreshImageList = vi.fn(async () => {});
  const refreshAllFolderTrees = vi.fn(async () => {});
  const handleImageSelect = vi.fn();
  const handleBackToLibrary = vi.fn();

  function Harness() {
    useRapidRoomListeners();
    fileOps = useFileOperations(refreshImageList, refreshAllFolderTrees, handleImageSelect, handleBackToLibrary, []);
    libraryActions = useLibraryActions(handleImageSelect);
    return null;
  }

  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  act(() => {
    root?.render(<Harness />);
  });

  return {
    getFileOps: () => fileOps,
    getLibraryActions: () => libraryActions,
    refreshImageList,
  };
}

describe('album tree synchronization after file operations (#565)', () => {
  it('preserves renamed photo paths when renaming an album after handleSaveRename', async () => {
    let backendAlbums: AlbumItem[] = [makeAlbum(['/p/IMG_1.ARW'])];
    let savedTree: AlbumItem[] | undefined;

    mockCommand(Invokes.RenameFiles, () => {
      backendAlbums = [makeAlbum(['/p/trip_1.ARW'])];
      return {
        files: [{ from: '/p/IMG_1.ARW', to: '/p/trip_1.ARW' }],
        images: [{ from: '/p/IMG_1.ARW', to: '/p/trip_1.ARW' }],
        photoCount: 1,
      };
    });
    mockCommand(Invokes.GetAlbums, () => structuredClone(backendAlbums));
    mockCommand(Invokes.SaveAlbums, (args) => {
      savedTree = args?.tree as AlbumItem[];
      backendAlbums = structuredClone(savedTree);
      return null;
    });

    const { getFileOps, getLibraryActions } = mountHooks();

    await act(async () => {
      await getFileOps().handleSaveRename('trip_{sequence}', DEFAULT_RENAME_OPTIONS);
    });

    expect((useLibraryStore.getState().albumTree[0] as Album).images).toEqual(['/p/trip_1.ARW']);

    await act(async () => {
      await getLibraryActions().handleRenameAlbumItem('Favorites');
    });

    expect(invoke).toHaveBeenCalledWith(Invokes.SaveAlbums, expect.anything());
    expect(savedTree).toBeDefined();
    expect((savedTree?.[0] as Album).name).toBe('Favorites');
    expect((savedTree?.[0] as Album).images).toEqual(['/p/trip_1.ARW']);
  });

  it('reloads albumTree on albums-changed events and after move/delete', async () => {
    let backendAlbums: AlbumItem[] = [makeAlbum(['/p/IMG_1.ARW'])];

    mockCommand(Invokes.MoveFiles, () => {
      backendAlbums = [makeAlbum(['/dst/IMG_1.ARW'])];
      return { '/p/IMG_1.ARW': '/dst/IMG_1.ARW' };
    });
    mockCommand(Invokes.GetAlbums, () => structuredClone(backendAlbums));

    mountHooks();

    await act(async () => {
      await transferFiles(JobKind.Move, ['/p/IMG_1.ARW'], '/dst');
    });
    expect((useLibraryStore.getState().albumTree[0] as Album).images).toEqual(['/dst/IMG_1.ARW']);

    // Simulate a backend-initiated change notifying via albums-changed.
    backendAlbums = [makeAlbum(['/moved-again/IMG_1.ARW'])];
    await act(async () => {
      await emit('albums-changed', null);
      await Promise.resolve();
    });
    expect((useLibraryStore.getState().albumTree[0] as Album).images).toEqual(['/moved-again/IMG_1.ARW']);
  });
});
