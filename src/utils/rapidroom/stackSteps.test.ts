// @vitest-environment jsdom
// #1329: one Ctrl+Z takes back one stack action, for all photos that it changed.
import { beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { startRename } from '../../test/renames';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import type { ImageFile, StackMember } from '../../types/library';
import { noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import {
  forgetLibraryChanges,
  libraryTimeline,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
  whileUndoWaits,
} from '../libraryUndo';
import { applyStacks, editStack } from '../photoStacks';
import { holdRatings, noteNewNames } from './pendingValues';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, values: Record<string, unknown> = {}) => [key, ...Object.values(values)].join(' '),
    language: 'en',
  },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: () => false, error: vi.fn(), info: vi.fn(), warning: vi.fn() }),
}));

type Disk = Record<string, StackMember | null>;
type Restore = { path: string; from: StackMember | null; to: StackMember | null };
/** What the files have, also of photos that the list does not show. */
let disk: Disk;
let unreadable: string[];
let gate: Promise<void>;
let stackNumber = 0;
const earlier = vi.fn(async () => {});

const write = (stacks: Disk) => {
  const updates = Object.entries(stacks).map(([path, stack]) => ({ path, stack, before: disk[path] ?? null }));
  Object.assign(disk, stacks);
  return updates;
};
const stackOf = (paths: string[]): Disk => {
  const id = `s${++stackNumber}`;
  return Object.fromEntries(paths.map((path, position) => [path, { id, position }]));
};
const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
const shown = () => Object.fromEntries(useLibraryStore.getState().imageList.map(({ path, stack }) => [path, stack]));

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  stackNumber = 0;
  unreadable = [];
  gate = Promise.resolve();
  noteNewPhotos(['/p/a.jpg', '/p/b.jpg', '/p/c.jpg', '/p/d.jpg']);
  disk = { '/p/c.jpg': { id: 'old', position: 0 }, '/p/b.jpg': { id: 'old', position: 1 }, '/p/a.jpg': null };
  mockCommand(Invokes.EditPhotoStack, async (args) => {
    await gate;
    const { paths, action } = args as { paths: string[]; action: string };
    const ids = new Set(paths.map((path) => disk[path]?.id));
    const members = Object.keys(disk).filter((path) => disk[path] && ids.has(disk[path]?.id));
    const all = [...new Set([...paths, ...members])];
    return write(action === 'unstack' ? Object.fromEntries(all.map((path) => [path, null])) : stackOf(all));
  });
  mockCommand(Invokes.ApplyPhotoStacks, (args) =>
    (args!.groups as string[][]).flatMap((group) => write(stackOf(group))),
  );
  mockCommand(Invokes.RestorePhotoStacks, (args) => {
    const answer = { updates: [] as unknown[], changed: [] as string[], gone: [], unsaved: [] as unknown[] };
    for (const group of args!.groups as Restore[][]) {
      const paths = group.map(({ path }) => path);
      if (paths.some((path) => unreadable.includes(path)))
        answer.unsaved.push(...paths.map((path) => ({ path, reason: 'Permission denied' })));
      else if (group.some(({ path, from, to }) => !same(disk[path], from) && !same(disk[path], to)))
        answer.changed.push(...paths);
      else answer.updates.push(...write(Object.fromEntries(group.map(({ path, to }) => [path, to ?? null]))));
    }
    return answer;
  });
  useUIStore.setState({ activeView: 'library' });
  // An album that has only two of the three photos.
  useLibraryStore.setState({
    imageList: ['/p/a.jpg', '/p/c.jpg'].map((path) => ({ path, stack: disk[path] }) as unknown as ImageFile),
    multiSelectedPaths: [],
  });
  recordLibraryChange({ label: 'earlier', undo: earlier, redo: async () => {} }, Date.now() - 1000);
});

it.each([
  ['stack', ['/p/a.jpg', '/p/c.jpg']],
  ['unstack', ['/p/c.jpg']],
  ['cover', ['/p/b.jpg']],
] as const)(
  'undo of "%s" brings the old stacks back, also of photos that the list does not have',
  async (action, paths) => {
    const before = { ...disk };
    await editStack([...paths], action);
    const after = { ...disk };
    expect(after).not.toEqual(before);

    await undoLibraryChange();
    expect(disk).toEqual(before);
    expect(shown()).toEqual({ '/p/a.jpg': null, '/p/c.jpg': { id: 'old', position: 0 } });
    await redoLibraryChange();
    expect(disk).toEqual(after);
    expect(shown()['/p/c.jpg']).toEqual(after['/p/c.jpg']);
    await undoLibraryChange();
    expect(disk).toEqual(before);
    expect(earlier).not.toHaveBeenCalled();
  },
);

it('Auto-stack is one step; a stack that changed since stays, one that fails is named and can be tried again', async () => {
  disk = Object.fromEntries('abcdef'.split('').map((name) => [`/p/${name}.jpg`, null]));
  const before = { ...disk };
  await applyStacks([
    ['/p/a.jpg', '/p/b.jpg'],
    ['/p/c.jpg', '/p/d.jpg'],
    ['/p/e.jpg', '/p/f.jpg'],
  ]);
  expect(useLibraryHistory.getState().past).toHaveLength(2);
  // By a merge, which is not a step.
  const joined = stackOf(['/p/new.jpg', '/p/a.jpg', '/p/b.jpg']);
  write(joined);
  unreadable = ['/p/d.jpg'];

  await undoLibraryChange();
  expect(disk['/p/a.jpg']).toEqual(joined['/p/a.jpg']);
  expect([disk['/p/e.jpg'], disk['/p/f.jpg']]).toEqual([null, null]);
  expect(disk['/p/c.jpg']).not.toBeNull();
  expect(vi.mocked(toast.info).mock.calls[0][0]).toBe('library.navigator.undo.newerStays a.jpg & b.jpg');
  expect(vi.mocked(toast.error).mock.calls[0][0]).toContain('c.jpg & d.jpg: Permission denied');

  unreadable = [];
  await redoLibraryChange();
  await undoLibraryChange();
  expect({ ...disk, ...joined }).toEqual({ ...before, ...joined });
});

it('an undo that can not write anything stays the next one', async () => {
  await editStack(['/p/c.jpg'], 'unstack');
  const step = nextLibraryUndo();
  unreadable = ['/p/b.jpg'];
  await undoLibraryChange();
  expect(nextLibraryUndo()).toBe(step);
  mockCommand(Invokes.RestorePhotoStacks, () => Promise.reject(new Error('This folder is offline')));
  await undoLibraryChange();
  expect(nextLibraryUndo()).toBe(step);
  expect(earlier).not.toHaveBeenCalled();
});

it('leaves out a deleted photo, and passes on to the step before once all are gone', async () => {
  await editStack(['/p/c.jpg'], 'unstack');
  noteGonePhotos(['/p/b.jpg']);
  await undoLibraryChange();
  expect([disk['/p/c.jpg'], disk['/p/b.jpg']]).toEqual([{ id: 'old', position: 0 }, null]);
  await redoLibraryChange();
  noteGonePhotos(['/p/c.jpg']);
  useLibraryStore.setState({ imageList: [] });
  await undoLibraryChange();
  expect(earlier).toHaveBeenCalledTimes(1);
});

it('Ctrl+Z while the stack is still being saved takes the stack back, not the step before', async () => {
  const before = { ...disk };
  let open = () => {};
  gate = new Promise((resolve) => (open = resolve));
  const done = editStack(['/p/a.jpg', '/p/c.jpg'], 'stack');
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith(Invokes.EditPhotoStack, expect.anything()));
  const undone = undoLibraryChange();
  open();
  await Promise.all([done, undone]);
  expect(disk).toEqual(before);
  expect(earlier).not.toHaveBeenCalled();
});

it('a stack made while a rename runs gets the new names and stands after it; the Editor sees the step', async () => {
  let end = () => {};
  const renamed = new Promise<void>((resolve) => (end = resolve));
  const rename = whileUndoWaits(async (at) => {
    const release = startRename({ '/p/a.jpg': '/p/x.jpg' });
    await holdRatings(renamed);
    release();
    noteNewNames((path) => (path === '/p/a.jpg' ? '/p/x.jpg' : path), ['/p/x.jpg']);
    disk['/p/x.jpg'] = null;
    delete disk['/p/a.jpg'];
    recordLibraryChange({ label: 'rename', movesFiles: true, undo: async () => {}, redo: async () => {} }, at);
  });
  await vi.waitFor(() => expect(useLibraryHistory.getState().past).toHaveLength(1));
  await new Promise((resume) => setTimeout(resume, 5));
  const done = editStack(['/p/a.jpg', '/p/c.jpg'], 'stack');
  await new Promise((resume) => setTimeout(resume, 20));
  expect(invoke).not.toHaveBeenCalledWith(Invokes.EditPhotoStack, expect.anything());
  end();
  await Promise.all([rename, done]);
  const labels = useLibraryHistory.getState().past.map(({ change }) => change.label);
  expect(labels).toEqual(['earlier', 'rename', 'stacks.undo.stack 3']);
  expect(disk['/p/x.jpg']).not.toBeNull();
  const { past } = useLibraryHistory.getState();
  expect(libraryTimeline(useLibraryHistory.getState(), true).current).toBe(past[2].at);
});
