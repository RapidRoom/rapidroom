import { toast } from 'react-toastify';
// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { emit, invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { Album, AlbumItem } from '../types/library';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { currentProjectPath, openProjectFile, setVideo } from '../store/useVideoStore';
import { createProject, settingsFor } from '../utils/video/model';
import { JobKind } from '../store/useProcessStore';
import { transferFiles, useFileOperations } from './useFileOperations';
import { resetAlbumSyncState } from '../utils/albums';
import { DEFAULT_RENAME_OPTIONS } from '../utils/batchRename';
import { recordLibraryChange, undoLibraryChange } from '../utils/libraryUndo';
import { useLibraryActions } from './useLibraryActions';
import { useRapidRoomListeners } from './useRapidRoomListeners';

const { prepareProject } = vi.hoisted(() => ({ prepareProject: vi.fn() }));
vi.mock('../store/videoTimelapse', async (load) => ({
  ...(await load<typeof import('../store/videoTimelapse')>()),
  prepareTimelapses: prepareProject,
}));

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
  resetAlbumSyncState();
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
    mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: structuredClone(backendAlbums), revision: 0 }));
    mockCommand(Invokes.SaveAlbums, (args) => {
      savedTree = args?.tree as AlbumItem[];
      backendAlbums = structuredClone(savedTree);
      return { tree: backendAlbums, revision: 1 };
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

  it('keeps the moved path when an album save is already in flight', async () => {
    let tree: AlbumItem[] = [makeAlbum(['/p/IMG_1.ARW'])];
    let revision = 0;
    const snapshot = () => ({ tree: structuredClone(tree), revision });
    mockCommand(Invokes.GetAlbumsSnapshot, snapshot);

    const started = Promise.withResolvers<void>();
    const resume = Promise.withResolvers<void>();
    let attempts = 0;
    mockCommand(Invokes.SaveAlbums, async (args) => {
      if (++attempts === 1) {
        started.resolve();
        await resume.promise;
      }
      if (args?.expectedRevision !== undefined && args.expectedRevision !== revision) {
        throw 'ALBUMS_CONFLICT: Albums changed on disk';
      }
      tree = structuredClone(args?.tree as AlbumItem[]);
      revision++;
      return snapshot();
    });

    const { getLibraryActions } = mountHooks();
    await act(async () => {
      const pending = getLibraryActions().handleRenameAlbumItem('Favorites');
      await started.promise;
      tree = [makeAlbum(['/dst/IMG_1.ARW'])];
      revision++;
      await emit('albums-changed', null);
      await Promise.resolve();
      await Promise.resolve();
      expect(useLibraryStore.getState().albumTree).toEqual(tree);
      resume.resolve();
      await pending;
    });

    expect(tree).toEqual([makeAlbum(['/dst/IMG_1.ARW'], 'Favorites')]);
    expect(useLibraryStore.getState().albumTree).toEqual(tree);
  });

  it('does not save from the store when the pre-edit read fails', async () => {
    const failRead = () => {
      throw new Error('temporary disk error');
    };
    mockCommand(Invokes.GetAlbumsSnapshot, failRead);
    mockCommand(Invokes.SaveAlbums, () => null);

    const { getLibraryActions } = mountHooks();
    await act(async () => getLibraryActions().handleRenameAlbumItem('Favorites'));

    expect(invoke).not.toHaveBeenCalledWith(Invokes.SaveAlbums, expect.anything());
  });

  it('ignores an older event refresh that finishes after the saved edit', async () => {
    let tree: AlbumItem[] = [makeAlbum(['/p/IMG_1.ARW'])];
    let revision = 0;
    const delayed = Promise.withResolvers<{ tree: AlbumItem[]; revision: number }>();
    let firstRead = true;
    const read = () => {
      if (!firstRead) return Promise.resolve({ tree: structuredClone(tree), revision });
      firstRead = false;
      return delayed.promise;
    };
    mockCommand(Invokes.GetAlbumsSnapshot, read);
    mockCommand(Invokes.SaveAlbums, (args) => {
      tree = structuredClone(args?.tree as AlbumItem[]);
      revision++;
      return { tree, revision };
    });

    const { getLibraryActions } = mountHooks();
    await act(async () => {
      await emit('albums-changed', null);
      await getLibraryActions().handleRenameAlbumItem('Favorites');
      expect(useLibraryStore.getState().albumTree).toEqual(tree);
      delayed.resolve({ tree: [makeAlbum(['/p/IMG_1.ARW'])], revision: 0 });
    });

    expect(useLibraryStore.getState().albumTree).toEqual(tree);
  });

  it('follows an open video project and refreshes albums before reporting a partial move', async () => {
    const from = '/p/trip.rrproj';
    const to = '/dst/trip.rrproj';
    const failure = 'Could not move the next photo';
    const albums = [makeAlbum(['/dst/IMG_1.ARW'])];
    setVideo({
      project: createProject('trip', settingsFor(undefined)),
      session: { kind: 'project', path: from, draft: false },
    });
    mockCommand(Invokes.MoveFiles, () => {
      // The same project can be reopened while the backend move is running.
      setVideo({ session: { kind: 'project', path: from, draft: false } });
      return {
        moved: { [from]: to, '/p/IMG_1.ARW': '/dst/IMG_1.ARW' },
        error: failure,
      };
    });
    mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: albums, revision: 1 }));
    try {
      const result = await transferFiles(JobKind.Move, [from, '/p/IMG_1.ARW', '/p/IMG_2.ARW'], '/dst').catch(
        (error: unknown) => String(error),
      );
      expect(currentProjectPath()).toBe(to);
      expect(useLibraryStore.getState().albumTree).toEqual(albums);
      expect(result).toContain(failure);
    } finally {
      setVideo({ session: null, project: null });
    }
  });

  it('retargets a real project open paused after loading the source file', async () => {
    const from = '/p/pending.rrproj';
    const to = '/dst/pending.rrproj';
    const project = createProject('pending', settingsFor(undefined));
    let loaded!: () => void;
    let resume!: (value: typeof project) => void;
    const reading = new Promise<void>((resolve) => (loaded = resolve));
    const preparing = new Promise<typeof project>((resolve) => (resume = resolve));
    prepareProject.mockImplementationOnce(() => {
      loaded();
      return preparing;
    });
    setVideo({ session: null, project: null });
    mockCommand(Invokes.VideoLoadProject, () => project);
    mockCommand(Invokes.MoveFiles, () => ({ moved: { [from]: to }, error: null }));
    mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 1 }));
    const opening = openProjectFile(from);
    try {
      await reading;
      await transferFiles(JobKind.Move, [from], '/dst');
      expect(currentProjectPath()).toBeNull();
      resume(project);
      await opening;
      expect(currentProjectPath()).toBe(to);
    } finally {
      resume(project);
      await opening;
      setVideo({ session: null, project: null });
    }
  });

  it('forgets earlier library changes after a rename, because their paths can now be other photos', async () => {
    const undo = vi.fn(async () => {});
    recordLibraryChange({ label: 'flag', undo, redo: undo });
    mockCommand(Invokes.RenameFiles, () => ({
      files: [{ from: '/p/IMG_1.ARW', to: '/p/IMG_2.ARW' }],
      images: [{ from: '/p/IMG_1.ARW', to: '/p/IMG_2.ARW' }],
      photoCount: 1,
    }));
    mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 0 }));
    const { getFileOps } = mountHooks();
    await act(async () => {
      await getFileOps().handleSaveRename('IMG_{sequence}', DEFAULT_RENAME_OPTIONS);
    });
    await undoLibraryChange();
    expect(undo).not.toHaveBeenCalled();
  });

  it('reloads albumTree on albums-changed events and after move/delete', async () => {
    let backendAlbums: AlbumItem[] = [makeAlbum(['/p/IMG_1.ARW'])];

    mockCommand(Invokes.MoveFiles, () => {
      backendAlbums = [makeAlbum(['/dst/IMG_1.ARW'])];
      return { moved: { '/p/IMG_1.ARW': '/dst/IMG_1.ARW' }, error: null };
    });
    mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: structuredClone(backendAlbums), revision: 0 }));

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

it('reports when the target group disappears during album creation', async () => {
  vi.mocked(toast.error).mockClear();
  useUIStore.setState({ albumActionTarget: 'group' });
  const snapshots = vi
    .fn()
    .mockReturnValueOnce({ revision: 0, tree: [{ type: 'group', name: 'Group', id: 'group', children: [] }] })
    .mockReturnValue({ revision: 1, tree: [] });
  mockCommand(Invokes.GetAlbumsSnapshot, snapshots);
  mockCommand(Invokes.SaveAlbums, () => {
    throw 'ALBUMS_CONFLICT: Albums changed';
  });
  const { getLibraryActions } = mountHooks();
  await act(async () => {
    await getLibraryActions().handleCreateAlbumItem('New', 'album');
  });
  expect(snapshots).toHaveBeenCalledTimes(2);
  expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('target group'));
});
