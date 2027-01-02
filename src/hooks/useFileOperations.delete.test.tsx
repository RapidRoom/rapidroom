// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { listWork } from '../test/listWork';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { JobKind } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import { resetAlbumSyncState } from '../utils/albums';
import type { DeleteOutcome } from '../utils/permanentDelete';
import { restoreLibraryMetadata, type StepSnapshot } from '../utils/filterExitUndo';
import {
  canUndoLibraryChange,
  forgetLibraryChanges,
  libraryTimeline,
  nextLibraryRedo,
  nextLibraryUndo,
  recordLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../utils/libraryUndo';
import { transferFiles, useFileOperations } from './useFileOperations';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock('i18next', () => ({
  default: { t: (key: string) => key },
}));

vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    isActive: () => false,
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
  }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement | undefined;

const trashRefused = (overrides: Partial<DeleteOutcome> = {}): DeleteOutcome => ({
  trashed: 0,
  notTrashed: ['/nas/IMG_1.ARW', '/nas/IMG_1.ARW.rrdata'],
  unfinishedRequests: ['/nas/IMG_1.ARW'],
  trashError: 'no trash on this share',
  network: true,
  ...overrides,
});

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  resetAlbumSyncState();
  vi.mocked(toast.info).mockClear();
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 0 }));
  mockCommand('delete_files_permanently', () => undefined);
  useLibraryStore.setState({
    activeAlbumId: null,
    albumTree: [],
    imageList: [],
    libraryActivePath: '/nas/IMG_1.ARW',
    multiSelectedPaths: ['/nas/IMG_1.ARW'],
  });
  useUIStore.setState({ confirmModalState: { isOpen: false } });
});

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount());
    root = undefined;
  }
  container?.remove();
  container = undefined;
});

function mountFileOps(handleImageSelect = vi.fn(), sortedImageList: ImageFile[] = []) {
  let fileOps!: ReturnType<typeof useFileOperations>;
  function Harness() {
    fileOps = useFileOperations(
      vi.fn(async () => {}),
      vi.fn(async () => {}),
      handleImageSelect,
      vi.fn(),
      sortedImageList,
    );
    return null;
  }
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  act(() => root?.render(<Harness />));
  return () => fileOps;
}

const permanentCalls = () => vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === 'delete_files_permanently');

it('Ctrl+Z after Delete explains where to look and leaves the star for the next press', async () => {
  const path = '/photos/star.raw';
  const star = {
    label: 'star',
    undo: vi.fn(() =>
      restoreLibraryMetadata(new Map([[path, { rating: 0, flag: null, color: null, changed: ['rating'] }]])),
    ),
    redo: async () => {},
    passesOn: true,
  };
  recordLibraryChange(star);
  mockCommand('delete_files_from_disk', () => trashRefused({ trashed: 1, notTrashed: [], unfinishedRequests: [] }));
  const getFileOps = mountFileOps();
  await act(async () => getFileOps().executeDelete([path]));
  expect(canUndoLibraryChange()).toBe(true);
  await undoLibraryChange();
  expect(toast.info).toHaveBeenCalledWith('library.navigator.undo.deleted');
  expect(star.undo).not.toHaveBeenCalled();
  expect(nextLibraryUndo()).toBe(star);
  expect(nextLibraryRedo()).toBeNull();
  await undoLibraryChange();
  expect(star.undo).toHaveBeenCalledOnce();
  expect(canUndoLibraryChange()).toBe(false);
  expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === Invokes.SetRatingForPaths)).toBe(false);
});

it('many deletes take one Ctrl+Z, and leave the steps and Redo alone', async () => {
  const step = (label: string) => ({ label, undo: async () => true, redo: async () => true });
  const [first, second] = [step('first'), step('second')];
  [first, second].forEach((change) => recordLibraryChange(change));
  await undoLibraryChange();
  mockCommand('delete_files_from_disk', () => trashRefused({ trashed: 1, notTrashed: [], unfinishedRequests: [] }));
  const getFileOps = mountFileOps();
  for (let photo = 0; photo < 101; photo++) await act(async () => getFileOps().executeDelete([`/photos/${photo}.raw`]));
  expect([nextLibraryUndo(), nextLibraryRedo()]).toEqual([first, second]);
  await undoLibraryChange();
  expect(toast.info).toHaveBeenCalledExactlyOnceWith('library.navigator.undo.deleted');
  await undoLibraryChange();
  expect(nextLibraryUndo()).toBeNull();
  expect(nextLibraryRedo()).toBe(first);
});

it('in the Editor, a Delete before a rename does not let Ctrl+Z reach the rename', async () => {
  mockCommand('delete_files_from_disk', () => trashRefused({ trashed: 1, notTrashed: [], unfinishedRequests: [] }));
  const getFileOps = mountFileOps();
  await act(async () => getFileOps().executeDelete(['/photos/a.raw']));
  expect(libraryTimeline(useLibraryHistory.getState(), true).current).not.toBeNull();
  recordLibraryChange({ label: 'rename', movesFiles: true, undo: async () => {}, redo: async () => {} });
  expect(libraryTimeline(useLibraryHistory.getState(), true).current).toBeNull();
});

describe('delete falls back to a permanent delete only after a yes (#645)', () => {
  it('asks before deleting what the trash refused, and deletes only that after a yes', async () => {
    mockCommand('delete_files_from_disk', () => trashRefused({ trashed: 3 }));
    const getFileOps = mountFileOps();

    const deleting = act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));
    await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));

    const modal = useUIStore.getState().confirmModalState;
    expect(modal.message).toContain('permanentDelete.files.network');
    expect(modal.confirmOnEnter).toBe(false);
    expect(modal.message).toContain('permanentDelete.partial');
    expect(permanentCalls()).toHaveLength(0);

    await act(async () => {
      modal.onConfirm?.();
      useUIStore.setState({ confirmModalState: { isOpen: false } });
    });
    await deleting;

    await undoLibraryChange();
    expect(toast.info).toHaveBeenCalledWith('library.navigator.undo.deleted');
    expect(canUndoLibraryChange()).toBe(false);
    expect(nextLibraryRedo()).toBeNull();
    expect(permanentCalls()).toEqual([
      [
        'delete_files_permanently',
        { files: ['/nas/IMG_1.ARW', '/nas/IMG_1.ARW.rrdata'], requests: ['/nas/IMG_1.ARW'] },
      ],
    ]);
  });

  it('keeps the files when the dialog is dismissed', async () => {
    mockCommand('delete_files_from_disk', () => trashRefused());
    const getFileOps = mountFileOps();

    const deleting = act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));
    await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));
    await act(async () => useUIStore.setState({ confirmModalState: { isOpen: false } }));
    await deleting;

    expect(permanentCalls()).toHaveLength(0);
    expect(toast.info).toHaveBeenCalledWith('permanentDelete.kept');
    expect(canUndoLibraryChange()).toBe(false);
    expect(useLibraryStore.getState().multiSelectedPaths).toEqual(['/nas/IMG_1.ARW']);
  });

  it('uses the local wording when the trash failed on a local disk', async () => {
    mockCommand('delete_files_from_disk', () => trashRefused({ network: false }));
    const getFileOps = mountFileOps();

    const deleting = act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));
    await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));
    expect(useUIStore.getState().confirmModalState.message).toContain('permanentDelete.files.local');
    await act(async () => useUIStore.setState({ confirmModalState: { isOpen: false } }));
    await deleting;
  });

  it('does not ask when the trash took everything', async () => {
    mockCommand('delete_files_from_disk', () => ({
      trashed: 2,
      notTrashed: [],
      unfinishedRequests: [],
      trashError: null,
      network: false,
    }));
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));

    expect(useUIStore.getState().confirmModalState.isOpen).toBe(false);
    expect(permanentCalls()).toHaveLength(0);
  });
});

describe('Delete + Associated while a newer refresh of the folder runs (#1090)', () => {
  const trashed = { trashed: 2, notTrashed: [], unfinishedRequests: [], trashError: null, network: false };
  const image = (path: string) => ({ path, modified: 0, is_edited: false, tags: null }) as unknown as ImageFile;
  // The refresh after the delete left the list as it was, with the deleted files in it.
  const listed = ['/p/1.ARW', '/p/1.JPG', '/p/2.ARW'].map(image);

  beforeEach(() => {
    mockCommand('delete_files_with_associated', () => trashed);
    useLibraryStore.setState({ imageList: listed, multiSelectedPaths: ['/p/1.ARW'], libraryActivePath: '/p/1.ARW' });
  });

  afterEach(() => {
    useEditorStore.setState({ selectedImage: null });
    useUIStore.setState({ activeView: 'library' });
  });

  it('opens the next photo in the Editor, not the deleted JPEG', async () => {
    useEditorStore.setState({ selectedImage: { path: '/p/1.ARW', isReady: true } as never });
    useUIStore.setState({ activeView: 'editor' });
    const select = vi.fn();
    const getFileOps = mountFileOps(select, listed);

    await act(async () => getFileOps().executeDelete(['/p/1.ARW'], { includeAssociated: true }));

    expect(select.mock.calls).toEqual([['/p/2.ARW']]);
  });

  it('selects the next photo in the library', async () => {
    const getFileOps = mountFileOps(vi.fn(), listed);

    await act(async () => getFileOps().executeDelete(['/p/1.ARW'], { includeAssociated: true }));

    expect(useLibraryStore.getState().multiSelectedPaths).toEqual(['/p/2.ARW']);
  });
});

describe('the network check cannot hold up the delete dialog (#645)', () => {
  it('opens the dialog without the network note when the check hangs', async () => {
    vi.useFakeTimers();
    try {
      mockCommand('paths_on_network_share', () => new Promise(() => {}));
      const getFileOps = mountFileOps();

      await act(async () => {
        getFileOps().handleDeleteSelected();
        await vi.advanceTimersByTimeAsync(1000);
      });
      expect(useUIStore.getState().confirmModalState.isOpen).toBe(false);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(600);
      });
      const modal = useUIStore.getState().confirmModalState;
      expect(modal.isOpen).toBe(true);
      expect(modal.message).not.toContain('permanentDelete.networkNote');
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('delete choices for a shot (#748)', () => {
  const plans = (rawOnlyAvailable: boolean) => [
    { choice: 'selected', available: true, files: ['/p/IMG.JPG'], kept: [] },
    { choice: 'wholeShot', available: true, files: ['/p/IMG.ARW', '/p/IMG.JPG', '/p/IMG.xmp'], kept: [] },
    {
      choice: 'rawOnly',
      available: rawOnlyAvailable,
      files: rawOnlyAvailable ? ['/p/IMG.ARW', '/p/IMG.xmp'] : [],
      kept: [],
    },
    { choice: 'derivativesOnly', available: false, files: [], kept: [] },
  ];

  beforeEach(() => {
    mockCommand('paths_on_network_share', () => false);
    useLibraryStore.setState({ multiSelectedPaths: ['/p/IMG.JPG'], libraryActivePath: '/p/IMG.JPG' });
    useUIStore.setState({ deleteChoicesModalState: { choices: [], isOpen: false } });
  });

  it('offers the choices and deletes by choice with exactly the listed files', async () => {
    mockCommand('plan_delete_choices', () => plans(true));
    mockCommand('delete_files_by_choice', () => ({
      trashed: 2,
      notTrashed: [],
      unfinishedRequests: [],
      trashError: null,
      network: false,
    }));
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().handleDeleteSelected());
    const modal = useUIStore.getState().deleteChoicesModalState;
    expect(modal.isOpen).toBe(true);
    expect(useUIStore.getState().confirmModalState.isOpen).toBe(false);
    expect(modal.choices.map((plan) => plan.choice)).toEqual(['selected', 'wholeShot', 'rawOnly', 'derivativesOnly']);

    await act(async () => modal.onConfirm?.('rawOnly', ['/p/IMG.ARW', '/p/IMG.xmp']));
    expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === 'delete_files_by_choice')).toEqual([
      [
        'delete_files_by_choice',
        { paths: ['/p/IMG.JPG'], choice: 'rawOnly', expectedFiles: ['/p/IMG.ARW', '/p/IMG.xmp'] },
      ],
    ]);
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === 'delete_files_from_disk')).toBe(false);
    // RAW only keeps the selected JPEG: the selection stays on it.
    expect(useLibraryStore.getState().libraryActivePath).toBe('/p/IMG.JPG');
  });

  it('keeps the plain confirmation when only "this file only" applies', async () => {
    mockCommand('plan_delete_choices', () => [
      plans(false)[0],
      { ...plans(false)[1], available: false },
      plans(false)[2],
      plans(false)[3],
    ]);
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().handleDeleteSelected());
    expect(useUIStore.getState().deleteChoicesModalState.isOpen).toBe(false);
    expect(useUIStore.getState().confirmModalState.isOpen).toBe(true);
  });

  it('keeps the "Remove from album" dialog in a local album (#637)', async () => {
    mockCommand('plan_delete_choices', () => plans(true));
    useLibraryStore.setState({ activeAlbumId: 'a1' });
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().handleDeleteSelected());
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === 'plan_delete_choices')).toBe(false);
    expect(useUIStore.getState().deleteChoicesModalState.isOpen).toBe(false);
    const modal = useUIStore.getState().confirmModalState;
    expect(modal.isOpen).toBe(true);
    expect(modal.secondaryText).toBe('library.delete.removeFromAlbum');
  });

  it('never plans choices for a virtual copy', async () => {
    mockCommand('plan_delete_choices', () => plans(true));
    useLibraryStore.setState({ multiSelectedPaths: ['/p/IMG.ARW?vc=a1b2c3'] });
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().handleDeleteSelected());
    expect(vi.mocked(invoke).mock.calls.some(([cmd]) => cmd === 'plan_delete_choices')).toBe(false);
    expect(useUIStore.getState().confirmModalState.isOpen).toBe(true);
  });
});

describe('delete inside an album offers to remove from the album instead (#637)', () => {
  const album = { type: 'album' as const, id: 'a1', name: 'Trip', images: ['/p/A.ARW', '/p/B.ARW', '/p/C.ARW'] };

  it('has no second choice outside an album', async () => {
    mockCommand('paths_on_network_share', () => false);
    const getFileOps = mountFileOps();
    await act(async () => getFileOps().requestDeletePaths(['/p/A.ARW']));
    const modal = useUIStore.getState().confirmModalState;
    expect(modal.isOpen).toBe(true);
    expect(modal.secondaryText).toBeUndefined();
    expect(modal.onSecondary).toBeUndefined();
  });

  it.each([
    ['the duplicates results', 'paths:duplicates'],
    ['a library view', 'library:all'],
    ['a smart album', 's1'],
  ])('has no second choice in %s, which hold no list of photos', async (_name, activeAlbumId) => {
    mockCommand('paths_on_network_share', () => false);
    useLibraryStore.setState({
      activeAlbumId,
      albumTree: [{ type: 'album', kind: 'smart', id: 's1', name: 'Best', images: [] }] as never,
    });
    const getFileOps = mountFileOps();
    await act(async () => getFileOps().requestDeletePaths(['/p/A.ARW']));
    const modal = useUIStore.getState().confirmModalState;
    expect(modal.isOpen).toBe(true);
    expect(modal.secondaryText).toBeUndefined();
    expect(modal.message).not.toContain('library.delete.albumNote');
  });

  it('removes the photos from the album and never calls a delete command', async () => {
    mockCommand('paths_on_network_share', () => false);
    mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [structuredClone(album)], revision: 1 }));
    const saved: unknown[] = [];
    mockCommand(Invokes.SaveAlbums, ({ tree } = {}) => {
      saved.push(tree);
      return { tree, revision: 2 };
    });
    const image = (path: string) => ({ path }) as never;
    useLibraryStore.setState({
      activeAlbumId: 'a1',
      albumTree: [album],
      imageList: album.images.map(image),
      multiSelectedPaths: ['/p/A.ARW', '/p/C.ARW'],
    });
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().handleDeleteSelected());
    const modal = useUIStore.getState().confirmModalState;
    expect(modal.secondaryText).toBe('library.delete.removeFromAlbum');
    expect(modal.message).toContain('library.delete.albumNote');

    await act(async () => modal.onSecondary?.());

    expect((saved[0] as (typeof album)[]).map((a) => a.images)).toEqual([['/p/B.ARW']]);
    expect(useLibraryStore.getState().imageList.map((i) => i.path)).toEqual(['/p/B.ARW']);
    const commands = vi.mocked(invoke).mock.calls.map(([cmd]) => cmd);
    expect(commands).not.toContain('delete_files_from_disk');
    expect(commands).not.toContain('delete_files_permanently');
  });

  it('keeps the plain delete for Immich albums', async () => {
    mockCommand('paths_on_network_share', () => false);
    useLibraryStore.setState({ activeAlbumId: 'immich:album:x' });
    const getFileOps = mountFileOps();
    await act(async () => getFileOps().requestDeletePaths(['/p/A.ARW']));
    expect(useUIStore.getState().confirmModalState.secondaryText).toBeUndefined();
  });
});

it('undo of a flag does not write to photos that were deleted since', async () => {
  const paths = ['/nas/a.ARW', '/nas/a.JPG', '/nas/a.ARW?vc=1', '/nas/b.ARW'];
  const writes: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void writes.push(args));
  mockCommand('delete_files_with_associated', () => trashRefused({ notTrashed: [], unfinishedRequests: [] }));
  useLibraryStore.setState({ imageList: paths.map((path) => ({ path }) as ImageFile) });
  const getFileOps = mountFileOps();
  await act(async () => getFileOps().executeDelete(['/nas/a.ARW'], { includeAssociated: true }));
  useLibraryStore.setState({ imageList: [] });

  const step: StepSnapshot = new Map(
    paths.map((path) => [path, { rating: 0, flag: null, color: null, changed: ['flag'] }]),
  );
  await act(() => restoreLibraryMetadata(step));
  expect(writes).toEqual([{ paths: ['/nas/b.ARW'], flag: null }]);
});

it('undo of a flag leaves moved photos alone until they are back', async () => {
  const [from, to] = ['/nas/a.ARW', '/nas/b/a.ARW'];
  const writes: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void writes.push(args));
  mockCommand(Invokes.MoveFiles, ({ sourcePaths } = {}) => ({
    moved: { [(sourcePaths as string[])[0]]: (sourcePaths as string[])[0] === from ? to : from },
    error: null,
  }));
  useLibraryStore.setState({ imageList: [] });
  const step: StepSnapshot = new Map([[from, { rating: 0, flag: null, color: null, changed: ['flag'] }]]);
  await transferFiles(JobKind.Move, [from], '/nas/b');
  await restoreLibraryMetadata(step);
  expect(writes).toEqual([]);
  await transferFiles(JobKind.Move, [to], '/nas');
  await restoreLibraryMetadata(step);
  expect(writes).toEqual([{ paths: [from], flag: null }]);
});

it('undo of a flag waits for a move that is running', async () => {
  const path = '/nas/c.ARW';
  const writes: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void writes.push(args));
  let finish!: (outcome: unknown) => void;
  mockCommand(Invokes.MoveFiles, () => new Promise((resolve) => (finish = resolve)));
  useLibraryStore.setState({ imageList: [{ path } as ImageFile] });
  const move = transferFiles(JobKind.Move, [path], '/nas/b');
  const undone = restoreLibraryMetadata(
    new Map([[path, { rating: 0, flag: null, color: null, changed: ['flag'] }]]) as StepSnapshot,
  );
  await vi.waitFor(() => expect(finish).toBeDefined());
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(writes).toEqual([]);
  finish({ moved: { [path]: '/nas/b/c.ARW' }, error: null });
  await Promise.all([move, undone]);
  expect(writes).toEqual([]);
});

it('goes to the next photo after a large delete without a search for each photo', async () => {
  const count = 2000;
  const paths = Array.from({ length: count }, (_, i) => `/photos/DSC${i}.ARW`);
  const images = [...paths, '/photos/next.ARW'].map((path) => ({ path }) as ImageFile);
  useLibraryStore.setState({ imageList: images, libraryActivePath: paths[0], multiSelectedPaths: paths });
  mockCommand('delete_files_from_disk', () => trashRefused({ trashed: count, notTrashed: [], unfinishedRequests: [] }));
  const getFileOps = mountFileOps(vi.fn(), images);
  const work = await listWork(() => act(async () => getFileOps().executeDelete(paths)));
  expect(work).toBeLessThan(count * 150);
  expect(useLibraryStore.getState().libraryActivePath).toBe('/photos/next.ARW');
});
