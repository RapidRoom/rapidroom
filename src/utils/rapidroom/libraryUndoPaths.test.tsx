// @vitest-environment jsdom
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { JobKind, useProcessStore } from '../../store/useProcessStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { useUIStore } from '../../store/useUIStore';
import { noteGonePhotos, restoreLibraryMetadata, type StepSnapshot } from '../filterExitUndo';
import { copyFilesInto, copyFolder, moveFiles, moveFolder, parentFolder, undoable } from '../libraryOps';
import {
  nextLibraryRedo,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../libraryUndo';
import { pasteFiles } from './pasteFiles';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, options?: { count?: number }) => `${key} ${options?.count ?? ''}`.trim(),
    language: 'en',
  },
}));
vi.mock('react-toastify', () => {
  const toast = Object.assign(vi.fn(), {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
    dismiss: vi.fn(),
    isActive: () => false,
  });
  return { toast };
});

const disk = new Map<string, string>();
const copied = new Map<string, string>();
/** Photos the backend can't copy or move. */
const locked = new Set<string>();
/** Folders that can't be read, as on a drive that is off. */
const offline = new Set<string>();
let isTrashRefused = false;

const files = () => Object.fromEntries([...disk].sort());
const nameOf = (path: string) => path.slice(path.lastIndexOf('/') + 1);
const outcome = { trashed: 1, notTrashed: [], unfinishedRequests: [], trashError: null, network: false };

// Behaves like copy_files, move_files, copy_folder, move_folder and rapidroom_copy_undo.rs.
const mockDisk = () => {
  mockCommand(Invokes.CopyFiles, (args) => {
    const created: string[] = [];
    let failed = 0;
    for (const source of args?.sourcePaths as string[]) {
      if (locked.has(source) || !disk.has(source)) {
        failed += 1;
        continue;
      }
      let target = `${args?.destinationFolder}/${nameOf(source)}`;
      while (disk.has(target)) target += '-2';
      disk.set(target, disk.get(source)!);
      copied.set(target, disk.get(source)!);
      created.push(target);
    }
    return { completed: created.length, renamed: 0, identicalSkipped: 0, failed, errors: [], created };
  });
  mockCommand('undo_copied_files', (args) => {
    const present = (args?.paths as string[]).filter((path) => disk.has(path));
    const changed = present.filter((path) => disk.get(path) !== copied.get(path));
    present.filter((path) => !changed.includes(path)).forEach((path) => disk.delete(path));
    return { ...outcome, changed };
  });
  mockCommand(Invokes.MoveFiles, (args) => {
    const moved: Record<string, string> = {};
    for (const source of args?.sourcePaths as string[]) {
      const target = `${args?.destinationFolder}/${nameOf(source)}`;
      if (locked.has(source) || !disk.has(source) || disk.has(target)) return { moved, error: `cannot move ${source}` };
      disk.set(target, disk.get(source)!);
      disk.delete(source);
      moved[source] = target;
    }
    return { moved, error: null };
  });
  mockCommand(Invokes.VideoExistingFiles, (args) => (args?.paths as string[]).filter((path) => disk.has(path)));
  const transferFolder = (from: string, into: string, keep: boolean) => {
    const target = `${into.replace(/\/$/, '')}/${nameOf(from)}`;
    for (const [path, content] of [...disk].filter(([path]) => path.startsWith(`${from}/`))) {
      disk.set(target + path.slice(from.length), content);
      if (!keep) disk.delete(path);
    }
    return target;
  };
  mockCommand(Invokes.CopyFolder, ({ path, destination } = {}) => transferFolder(`${path}`, `${destination}`, true));
  mockCommand(Invokes.MoveFolder, ({ path, destination } = {}) => {
    if (![...disk.keys()].some((file) => file.startsWith(`${path}/`))) throw new Error('No such folder');
    return transferFolder(`${path}`, `${destination}`, false);
  });
  mockCommand('are_gone_from', ({ folder, paths } = {}) => {
    const isThere = (path: string) => [...disk.keys()].some((file) => file === path || file.startsWith(`${path}/`));
    return !offline.has(`${folder}`) && !(paths as string[]).some(isThere);
  });
  mockCommand('undo_copied_folder', (args) => {
    const inside = [...disk.keys()].filter((path) => path.startsWith(`${args?.path}/`));
    if (inside.some((path) => disk.get(path) === 'added')) return null;
    if (isTrashRefused && !args?.permanently) return { ...outcome, trashed: 0, notTrashed: [args?.path] };
    inside.forEach((path) => disk.delete(path));
    return outcome;
  });
};

const recordOlderStep = () => {
  const undo = vi.fn(() => Promise.resolve());
  recordLibraryChange({ label: 'rating', undo, redo: () => Promise.resolve() });
  return undo;
};

const flagStep = (path: string): StepSnapshot =>
  new Map([[path, { rating: 0, flag: null, color: null, changed: ['flag'] }]]);

const setClipboard = (paths: string[]) => useProcessStore.setState({ copiedFilePaths: paths });

beforeEach(() => {
  resetTauriMock();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  useLibraryHistory.setState({ past: [], future: [] });
  disk.clear();
  copied.clear();
  locked.clear();
  offline.clear();
  isTrashRefused = false;
  for (const name of ['1', '2', '3']) disk.set(`/a/${name}`, `photo ${name}`);
  disk.set('/b/1', 'another photo');
  mockDisk();
});

it('undo and redo of a pasted copy touch only the photos the copy created', async () => {
  const before = files();
  setClipboard(['/a/1', '/a/2?vc=x', '/a/2']);
  await pasteFiles(JobKind.Copy, '/b');
  const after = files();
  expect(after).toEqual({ ...before, '/b/1-2': 'photo 1', '/b/2': 'photo 2' });
  expect(nextLibraryUndo()?.label).toBe('library.navigator.actions.copyFiles 2');

  await undoLibraryChange();
  expect(files()).toEqual(before);
  await redoLibraryChange();
  expect(files()).toEqual(after);
  await undoLibraryChange();
  expect(files()).toEqual(before);
  expect(useProcessStore.getState().copiedFilePaths).toHaveLength(3);
});

it('a copy next to the original gets an undo step', async () => {
  const before = files();
  setClipboard(['/a/1']);
  await pasteFiles(JobKind.Copy, '/a');
  expect(files()).toEqual({ ...before, '/a/1-2': 'photo 1' });
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

it('a copy that failed halfway takes back what was copied, and one that created nothing records no step', async () => {
  const before = files();
  locked.add('/a/2');
  await copyFilesInto(['/a/1', '/a/2'], '/b');
  expect(nextLibraryUndo()?.label).toBe('library.navigator.actions.copyFiles 1');
  await undoLibraryChange();
  expect(files()).toEqual(before);

  useLibraryHistory.setState({ past: [], future: [] });
  await copyFilesInto(['/a/2'], '/b');
  expect(nextLibraryUndo()).toBeNull();
});

it('a copy that somebody changed stays, is named, and is not copied a second time by a redo', async () => {
  await copyFilesInto(['/a/2', '/a/3'], '/b');
  disk.set('/b/3', 'changed');
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/b/3': 'changed' });
  expect(disk.has('/b/2')).toBe(false);
  expect(toast.info).toHaveBeenCalledWith('library.changedCopiesStay');
  expect(nextLibraryRedo()).toBeNull();
});

it('undo and redo of a pasted move bring every photo back to its own folder', async () => {
  disk.set('/c/4', 'photo 4');
  const before = files();
  setClipboard(['/a/2', '/c/4']);
  await pasteFiles(JobKind.Move, '/b');
  const after = files();
  expect(after).toEqual({
    '/a/1': 'photo 1',
    '/a/3': 'photo 3',
    '/b/1': 'another photo',
    '/b/2': 'photo 2',
    '/b/4': 'photo 4',
  });
  expect(useProcessStore.getState().copiedFilePaths).toEqual([]);

  await undoLibraryChange();
  expect(files()).toEqual(before);
  await redoLibraryChange();
  expect(files()).toEqual(after);
});

it('what was done while a move ran is undone before the move', async () => {
  const move = vi.fn();
  let go = () => {};
  const moved = new Promise<void>((resolve) => (go = resolve));
  const running = undoable(
    'move',
    () => moved,
    async () => move(),
    { movesFiles: true },
  );
  await new Promise((resolve) => setTimeout(resolve, 5));
  const undo = vi.fn(() => Promise.resolve());
  recordLibraryChange({ label: 'paste', undo, redo: undo });
  go();
  await running;
  await undoLibraryChange();
  expect([undo, move].map((step) => step.mock.calls.length)).toEqual([1, 0]);
});

it('a move that stopped halfway takes back what was moved and leaves the rest on the clipboard', async () => {
  const before = files();
  setClipboard(['/a/2', '/a/1', '/a/3']);
  await pasteFiles(JobKind.Move, '/b');
  expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedMove');
  expect(useProcessStore.getState().copiedFilePaths).toEqual(['/a/1', '/a/3']);
  expect(nextLibraryUndo()?.label).toBe('library.navigator.actions.moveFiles 1');
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

it('a photo that cannot go back keeps the step, and no older step runs before it', async () => {
  const older = recordOlderStep();
  await moveFiles(['/a/2', '/a/3'], '/b');
  disk.set('/a/3', 'a new photo with that name');
  await undoLibraryChange();
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/a/2': 'photo 2', '/a/3': 'a new photo with that name', '/b/3': 'photo 3' });
  expect(older).not.toHaveBeenCalled();

  disk.delete('/a/3');
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/a/2': 'photo 2', '/a/3': 'photo 3' });
  await undoLibraryChange();
  expect(older).toHaveBeenCalledOnce();
});

it('when a moved photo is gone the others go back, and older steps that name it end', async () => {
  const older = recordOlderStep();
  await moveFiles(['/a/2', '/a/3'], '/b');
  disk.delete('/b/3');
  await undoLibraryChange();
  expect(files()).toEqual({ '/a/1': 'photo 1', '/a/2': 'photo 2', '/b/1': 'another photo' });
  await undoLibraryChange();
  expect(older).not.toHaveBeenCalled();
});

it('an older flag step reaches a moved photo again once the move is undone', async () => {
  const written: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void written.push(args?.paths));
  await moveFiles(['/a/2'], '/b');
  await restoreLibraryMetadata(flagStep('/a/2'));
  expect(written).toEqual([]);
  await undoLibraryChange();
  await restoreLibraryMetadata(flagStep('/a/2'));
  expect(written).toEqual([['/a/2']]);
});

it('a flag step reaches a copy at the path of an earlier photo, but not after the copy is undone', async () => {
  const written: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void written.push(args?.paths));
  await moveFiles(['/b/1'], '/c');
  await copyFilesInto(['/a/1'], '/b');
  await restoreLibraryMetadata(flagStep('/b/1'));
  expect(written).toEqual([['/b/1']]);
  await undoLibraryChange();
  await restoreLibraryMetadata(flagStep('/b/1'));
  expect(written).toHaveLength(1);
  await redoLibraryChange();
  await restoreLibraryMetadata(flagStep('/b/1'));
  expect(written).toHaveLength(2);
});

it('undo of a move onto the same photo copies it back, and steps still reach the one that was there', async () => {
  const written: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void written.push(args?.paths));
  disk.set('/both/2', 'photo 2');
  const before = files();
  mockCommand(Invokes.MoveFiles, () => {
    disk.set('/both/3', 'photo 3');
    ['/a/2', '/a/3'].forEach((path) => disk.delete(path));
    return { moved: { '/a/2': '/both/2', '/a/3': '/both/3' }, error: null, merged: { '/a/2': 'note' } };
  });
  await moveFiles(['/a/2', '/a/3'], '/both');
  mockDisk();
  let isBlocked = true;
  mockCommand('undo_merged_moves', ({ photos } = {}) => {
    expect(photos).toEqual(['note']);
    if (isBlocked) return { moved: {}, error: 'name taken' };
    disk.set('/a/2', disk.get('/both/2')!);
    return { moved: { '/both/2': '/a/2' }, error: null };
  });

  await undoLibraryChange();
  expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedMove');
  expect(files()).toEqual({ ...before, '/a/2': undefined });
  expect(nextLibraryUndo()).not.toBeNull();
  isBlocked = false;
  await undoLibraryChange();
  expect(files()).toEqual(before);
  await restoreLibraryMetadata(flagStep('/both/2'));
  await restoreLibraryMetadata(flagStep('/a/2'));
  expect(written).toEqual([['/both/2'], ['/a/2']]);
});

it('when all moved photos are gone the history ends, but not while their drive is off', async () => {
  const older = recordOlderStep();
  await moveFiles(['/a/2'], '/c');
  disk.delete('/c/2');
  offline.add('/c');
  await undoLibraryChange();
  expect(useLibraryHistory.getState().past).toHaveLength(2);
  offline.clear();
  await undoLibraryChange();
  expect(useLibraryHistory.getState().past).toEqual([]);
  expect(older).not.toHaveBeenCalled();
});

it('the same for a moved folder that is gone', async () => {
  recordOlderStep();
  await moveFolder('/a', '/b');
  disk.set('/a/1', 'a new folder in the old place');
  mockCommand(Invokes.MoveFolder, () => Promise.reject(new Error('A folder with that name already exists.')));
  await undoLibraryChange();
  expect(useLibraryHistory.getState().past).toHaveLength(2);
  [...disk.keys()].filter((path) => path.startsWith('/b/a/')).forEach((path) => disk.delete(path));
  await undoLibraryChange();
  expect(useLibraryHistory.getState().past).toEqual([]);
});

it('steps still reach a copy that stayed after its undo', async () => {
  const written: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void written.push(args?.paths));
  await copyFilesInto(['/a/2'], '/stay');
  disk.set('/stay/2', 'changed');
  await undoLibraryChange();
  await restoreLibraryMetadata(flagStep('/stay/2'));
  expect(written).toEqual([['/stay/2']]);
});

it('steps know which photos are gone after their folder moved', async () => {
  const written: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void written.push(args?.paths));
  disk.set('/from/day/1', 'photo');
  noteGonePhotos(['/to/day/1']);
  await moveFolder('/from/day', '/to');
  await restoreLibraryMetadata(flagStep('/to/day/1'));
  expect(written).toEqual([['/to/day/1']]);

  noteGonePhotos(['/to/day/2']);
  await undoLibraryChange();
  await restoreLibraryMetadata(flagStep('/from/day/2'));
  expect(written).toHaveLength(1);
});

it('a photo that came into a copied folder while the question was open is not deleted for good', async () => {
  isTrashRefused = true;
  await copyFolder('/a', '/b');
  const undone = undoLibraryChange();
  await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));
  disk.set('/b/a/new', 'added');
  useUIStore.getState().confirmModalState.onConfirm?.();
  await undone;
  expect(disk.has('/b/a/new')).toBe(true);
  expect(toast.info).toHaveBeenCalledWith('library.changedCopiesStay');
});

it('undo and redo of a moved and of a copied folder', async () => {
  const before = files();
  await moveFolder('/a', '/b');
  const moved = files();
  expect(moved).toMatchObject({ '/b/a/1': 'photo 1', '/b/1': 'another photo' });
  await undoLibraryChange();
  expect(files()).toEqual(before);
  await redoLibraryChange();
  expect(files()).toEqual(moved);
  await undoLibraryChange();

  await copyFolder('/a', '/b');
  const copy = files();
  expect(Object.keys(copy)).toHaveLength(7);
  await undoLibraryChange();
  expect(files()).toEqual(before);
  await redoLibraryChange();
  expect(files()).toEqual(copy);
  disk.set('/b/a/new', 'added');
  await undoLibraryChange();
  expect(files()).toEqual({ ...copy, '/b/a/new': 'added' });
  expect(toast.info).toHaveBeenCalledWith('library.changedCopiesStay');
  expect(invoke).not.toHaveBeenCalledWith(Invokes.DeleteFolder, expect.anything());
});

it.each([
  ['/photos/trip/1.raw', '/photos/trip'],
  ['/photos', '/'],
  ['D:\\photos\\1.raw', 'D:\\photos'],
  ['D:\\photos', 'D:\\'],
])('the undo of a move sends %s back into %s', (path, folder) => {
  expect(parentFolder(path)).toBe(folder);
});
