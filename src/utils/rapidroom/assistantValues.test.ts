// @vitest-environment jsdom
// #1329: what an assistant sets with one call is taken back with one Ctrl+Z.
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { startRename } from '../../test/renames';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import {
  forgetLibraryChanges,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../libraryUndo';
import { setAssistantValues } from './assistantValues';
import { holdRatings, noteNewNames } from './pendingValues';
import type { GivenValues } from './valueSteps';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, values: Record<string, unknown> = {}) => [key, ...Object.values(values)].join(' '),
    language: 'en',
  },
}));

const SET = 'set_mcp_image_metadata';
type Values = { rating: number; flag: ImageFlag | null; label: string | null };
let disk: Record<string, Values>;
let unreadable: string[];
let gate: Promise<void>;
const earlier = vi.fn(async () => {});
const check = vi.fn();
const A = '/p/a.jpg';
const B = '/p/b.jpg';
const COPY = '/p/a.jpg?vc=abc123';

const write = (paths: string[], values: Partial<Values>) => {
  const unsaved = paths.filter((path) => unreadable.includes(path));
  for (const path of paths) {
    if (unsaved.includes(path)) continue;
    const clears = values.rating && values.flag === undefined && disk[path].flag === ImageFlag.Reject;
    disk[path] = { ...disk[path], ...values, ...(clears ? { flag: null } : {}) };
  }
  return unsaved.map((path) => ({ path, reason: 'Permission denied' }));
};

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  noteNewPhotos([A, B, COPY]);
  unreadable = [];
  gate = Promise.resolve();
  disk = {
    [A]: { rating: 2, flag: ImageFlag.Reject, label: 'red' },
    [COPY]: { rating: 0, flag: null, label: null },
    [B]: { rating: 4, flag: ImageFlag.Pick, label: 'blue' },
  };
  mockCommand(Invokes.ReadPendingValues, (args) =>
    (args!.paths as string[]).filter((path) => disk[path]).map((path) => ({ path, ...disk[path] })),
  );
  mockCommand(SET, async (args) => {
    await gate;
    const { rating, flag, colorLabel } = args!.changes as GivenValues;
    const values = { rating, flag, label: colorLabel };
    const given = Object.fromEntries(Object.entries(values).filter(([, value]) => value !== undefined));
    if (write(args!.paths as string[], given).length > 0) throw 'Not saved: some photos';
  });
  mockCommand(Invokes.SetRatingForPaths, (args) => write(args!.paths as string[], { rating: args!.rating as number }));
  mockCommand(Invokes.SetFlagForPaths, (args) => write(args!.paths as string[], { flag: args!.flag as ImageFlag }));
  mockCommand(Invokes.SetColorLabelForPaths, (args) =>
    write(args!.paths as string[], { label: args!.color as string | null }),
  );
  useUIStore.setState({ activeView: 'library' });
  // The assistant can change photos of a folder that is not open.
  useLibraryStore.setState({ imageList: [{ path: A, ...disk[A] } as unknown as ImageFile], multiSelectedPaths: [] });
  recordLibraryChange({ label: 'earlier', undo: earlier, redo: async () => {} }, Date.now() - 1000);
});

it.each<GivenValues>([
  { rating: 4 },
  { rating: 0 },
  { flag: ImageFlag.Reject },
  { colorLabel: null },
  { rating: 5, flag: ImageFlag.Pick, colorLabel: 'green' },
])('one undo takes back %o on all photos of the call, and Redo gives it again', async (changes) => {
  const before = structuredClone(disk);
  await setAssistantValues([A, COPY, B], changes, check);
  const after = structuredClone(disk);
  expect(after).not.toEqual(before);
  await undoLibraryChange();
  expect(disk).toEqual(before);
  await redoLibraryChange();
  expect(disk).toEqual(after);
  await undoLibraryChange();
  expect(disk).toEqual(before);
  expect(earlier).not.toHaveBeenCalled();
});

it('counts and changes only the photos that got something new, and only those values', async () => {
  await setAssistantValues([A, COPY, B], { rating: 4 }, check);
  expect(nextLibraryUndo()?.label).toBe('library.navigator.undo.assistant 2');
  disk[A].label = 'green';
  await undoLibraryChange();
  expect(disk[A]).toEqual({ rating: 2, flag: ImageFlag.Reject, label: 'green' });
  expect(invoke.mock.calls.flatMap(([, args]) => (args?.rating === undefined ? [] : args.paths))).not.toContain(B);

  await setAssistantValues([B], { rating: 4 }, check);
  expect(useLibraryHistory.getState().past.map(({ change }) => change.label)).toEqual(['earlier']);
});

it('when a part could not be saved, the assistant hears it and the step has the rest', async () => {
  unreadable = [B];
  const before = structuredClone(disk);
  await expect(setAssistantValues([A, B], { rating: 1 }, check)).rejects.toBe('Not saved: some photos');
  expect(nextLibraryUndo()?.label).toBe('library.navigator.undo.assistant 1');
  unreadable = [];
  await undoLibraryChange();
  expect(disk).toEqual(before);
});

it('a call that was refused or changed nothing leaves no step', async () => {
  check.mockImplementationOnce(() => {
    throw new Error('read-only');
  });
  await expect(setAssistantValues([A], { rating: 1 }, check)).rejects.toThrow('read-only');
  expect(invoke).not.toHaveBeenCalledWith(SET, expect.anything());
  unreadable = [A];
  await expect(setAssistantValues([A], { rating: 1 }, check)).rejects.toBe('Not saved: some photos');
  expect(nextLibraryUndo()?.label).toBe('earlier');
});

it('leaves out a deleted photo, and passes on to the step before once all are gone', async () => {
  await setAssistantValues([COPY, B], { rating: 1 }, check);
  noteGonePhotos([B]);
  await undoLibraryChange();
  expect([disk[COPY].rating, disk[B].rating]).toEqual([0, 1]);
  await redoLibraryChange();
  noteGonePhotos([COPY]);
  await undoLibraryChange();
  expect(earlier).toHaveBeenCalledTimes(1);
});

it('Ctrl+Z while it is still being saved takes it back, not the step before', async () => {
  const before = structuredClone(disk);
  let open = () => {};
  gate = new Promise((resolve) => (open = resolve));
  const done = setAssistantValues([A, B], { rating: 1 }, check);
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith(SET, expect.anything()));
  const undone = undoLibraryChange();
  open();
  await Promise.all([done, undone]);
  expect(disk).toEqual(before);
  expect(earlier).not.toHaveBeenCalled();
});

it('waits for a rename and then names the photos as they are called now', async () => {
  let end = () => {};
  const renamed = new Promise<void>((resolve) => (end = resolve));
  const release = startRename({ [A]: '/p/x.jpg' });
  void holdRatings(renamed);
  const done = setAssistantValues([A], { rating: 1 }, check);
  await new Promise((resume) => setTimeout(resume, 20));
  expect(invoke).not.toHaveBeenCalledWith(SET, expect.anything());
  release();
  noteNewNames((path) => (path === A ? '/p/x.jpg' : path), ['/p/x.jpg']);
  disk = { '/p/x.jpg': disk[A] };
  end();
  expect(await done).toEqual(['/p/x.jpg']);
  expect(check).toHaveBeenCalledWith(['/p/x.jpg']);
  await undoLibraryChange();
  expect(disk['/p/x.jpg'].rating).toBe(2);
});

it('two calls at once: each step takes back its own stars, the newer one first', async () => {
  let open = () => {};
  gate = new Promise((resolve) => (open = resolve));
  const calls = [3, 5].map((rating) => setAssistantValues([B], { rating }, check));
  await new Promise((resume) => setTimeout(resume, 5));
  open();
  await Promise.all(calls);
  const seen = [disk[B].rating];
  for (const step of [undoLibraryChange, undoLibraryChange, redoLibraryChange, redoLibraryChange]) {
    await step();
    seen.push(disk[B].rating);
  }
  expect(seen).toEqual([5, 3, 4, 3, 5]);
});

it('a call that waits for the one before it follows a rename meanwhile', async () => {
  let open = () => {};
  gate = new Promise((resolve) => (open = resolve));
  const first = setAssistantValues([A], { rating: 1 }, check);
  const second = setAssistantValues([B], { rating: 1 }, check);
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith(SET, expect.anything()));
  noteNewNames((path) => (path === B ? '/p/y.jpg' : path), ['/p/y.jpg']);
  disk = { [A]: disk[A], '/p/y.jpg': disk[B] };
  open();
  await first;
  expect(await second).toEqual(['/p/y.jpg']);
  expect(disk['/p/y.jpg'].rating).toBe(1);
});
