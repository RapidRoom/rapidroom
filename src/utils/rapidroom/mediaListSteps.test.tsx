// @vitest-environment jsdom
// #1329: stars, flags and labels given in the media list of a video project can be taken back there.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { startRename } from '../../test/renames';
import { flagMedia, labelMedia, rateMedia, usePoolMetadata } from '../../components/video/mediaPool/poolMetadata';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { editProject, useVideoStore } from '../../store/useVideoStore';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import type { MediaRef } from '../../types/video';
import { createProject, settingsFor } from '../video/model';
import { noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import { forgetLibraryChanges, recordLibraryChange, undoLibraryChange, useLibraryHistory } from '../libraryUndo';
import { holdRatings, noteNewNames } from './pendingValues';
import { projectEditHistory, redoInProject, undoInProject } from './projectUndo';

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

type Values = { rating: number; flag: ImageFlag | null; label: string | null };
// The Library shows the folder of A. B is from another one.
const A = '/photos/a.MP4';
let B: string;
let clips = 0;
const initialVideo = useVideoStore.getState();
const project = createProject('Trip', settingsFor(undefined));
const other = vi.fn(async () => {});
let disk: Record<string, Values>;
let unreadable: string[];
let gate: Promise<void>;
let root: Root;
let shown: ReturnType<typeof usePoolMetadata>['files'];

const settle = () => act(() => new Promise<void>((resume) => setTimeout(resume, 20)));
const write = async (args: Record<string, unknown> | undefined, values: Partial<Values>) => {
  await gate;
  const paths = args!.paths as string[];
  for (const path of paths) {
    if (unreadable.includes(path)) continue;
    const clears = values.rating && disk[path].flag === ImageFlag.Reject;
    disk[path] = { ...disk[path], ...values, ...(clears ? { flag: null } : {}) };
  }
  return paths.filter((path) => unreadable.includes(path)).map((path) => ({ path, reason: 'Permission denied' }));
};
const read = (args: Record<string, unknown> | undefined) =>
  (args!.paths as string[]).filter((path) => disk[path]).map((path) => ({ path, modified: 1, ...disk[path] }));
const name = (next: string) => editProject((current) => ({ ...current, name: next }));
const current = () => useVideoStore.getState().project?.name;
const openProject = (id: string) =>
  useVideoStore.setState({
    session: { kind: 'project', path: `/p/${id}.rrproj`, draft: true } as never,
    project: { ...project, id },
    past: [],
    future: [],
  });
const values = (path: string) => {
  const { rating, flag, label } = shown[path];
  return { rating, flag, label };
};
const press = async (run: () => void) => {
  await act(async () => run());
  await settle();
};
// Steps in the same millisecond have no order.
const later = () => new Promise((resume) => setTimeout(resume, 3));

beforeEach(async () => {
  resetTauriMock();
  forgetLibraryChanges();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  // The list keeps what it read for an earlier test.
  B = `/clips/b${++clips}.MP4`;
  noteNewPhotos([A, B]);
  unreadable = [];
  gate = Promise.resolve();
  disk = {
    [A]: { rating: 2, flag: ImageFlag.Reject, label: 'red' },
    [B]: { rating: 1, flag: ImageFlag.Pick, label: null },
  };
  for (const command of [Invokes.GetAlbumImages, Invokes.ReadPendingValues]) mockCommand(command, read);
  mockCommand(Invokes.SetRatingForPaths, (args) => write(args, { rating: args!.rating as number }));
  mockCommand(Invokes.SetFlagForPaths, (args) => write(args, { flag: args!.flag as ImageFlag | null }));
  mockCommand(Invokes.SetColorLabelForPaths, (args) => write(args, { label: args!.color as string | null }));
  mockCommand(Invokes.VideoSetProject, () => 1);
  mockCommand(Invokes.VideoRenderFrame, () => undefined);
  useUIStore.setState({ activeView: 'editor' });
  useLibraryStore.setState({
    imageList: [{ path: A, tags: ['color:red'], ...disk[A] } as unknown as ImageFile],
    imageRatings: { [A]: 2 },
    multiSelectedPaths: [],
  });
  openProject('trip');
  const media = [A, B].map((path) => ({ id: path, path, kind: 'video' })) as MediaRef[];
  root = createRoot(document.createElement('div'));
  await act(async () =>
    root.render(
      createElement(function Pool() {
        shown = usePoolMetadata(media, false).files;
        return null;
      }),
    ),
  );
  await settle();
  expect(values(B)).toEqual(disk[B]);
});

afterEach(async () => {
  await act(async () => root.unmount());
  useVideoStore.setState(initialVideo, true);
});

it.each<[string, () => void]>([
  ['stars', () => rateMedia([A, B], 4)],
  ['a flag', () => flagMedia([B, A], null)],
  ['a label', () => labelMedia([A, B], 'green')],
])('Ctrl+Z in the project takes back %s, also of a clip that the grid does not show', async (_, give) => {
  const before = structuredClone(disk);
  await press(give);
  const after = structuredClone(disk);
  for (const path of [A, B]) expect(after[path]).not.toEqual(before[path]);
  expect(projectEditHistory()).toMatchObject({ canUndo: true, canRedo: false });
  await press(undoInProject);
  expect(disk).toEqual(before);
  expect({ [A]: values(A), [B]: values(B) }).toEqual(before);
  expect(projectEditHistory()).toMatchObject({ canUndo: false, canRedo: true });
  await press(redoInProject);
  expect(disk).toEqual(after);
  expect({ [A]: values(A), [B]: values(B) }).toEqual(after);
  await press(undoInProject);
  expect(disk).toEqual(before);
});

it('goes back through edits of the project and stars in the order in which they were made', async () => {
  await press(() => name('One'));
  await later();
  await press(() => rateMedia([B], 4));
  await later();
  await press(() => name('Two'));
  const seen: unknown[] = [];
  const look = () => seen.push([current(), disk[B].rating]);
  for (const run of [undoInProject, undoInProject, undoInProject, redoInProject, redoInProject, redoInProject]) {
    await later();
    await press(run);
    look();
  }
  expect(seen).toEqual([
    ['One', 4],
    ['One', 1],
    ['Trip', 1],
    ['One', 1],
    ['One', 4],
    ['Two', 4],
  ]);
});

it('stars given after an undo leave the edits of the project that Redo can bring back', async () => {
  await press(() => name('One'));
  await press(undoInProject);
  await later();
  await press(() => rateMedia([B], 4));
  await press(redoInProject);
  expect([current(), disk[B].rating]).toEqual(['One', 4]);
});

it('leaves other steps of the Library alone, and those of another project', async () => {
  await press(() => name('One'));
  await later();
  recordLibraryChange({ label: 'other', undo: other, redo: other });
  await press(undoInProject);
  expect(current()).toBe('Trip');
  await press(undoInProject);
  expect(other).not.toHaveBeenCalled();

  await press(() => rateMedia([B], 4));
  openProject('second');
  await press(undoInProject);
  expect(disk[B].rating).toBe(4);
  expect(projectEditHistory()?.canUndo).toBe(false);
  // In the Library it is a step like the others.
  await press(() => void undoLibraryChange());
  expect(disk[B].rating).toBe(1);
  expect(values(B).rating).toBe(1);
});

it('keeps only what was saved: a clip that failed is not in the step', async () => {
  unreadable = [B];
  await press(() => labelMedia([A, B], 'green'));
  expect(values(B).label).toBeNull();
  unreadable = [];
  const sent = invoke.mock.calls.length;
  await press(undoInProject);
  expect(disk[A].label).toBe('red');
  expect(invoke.mock.calls.slice(sent).flatMap(([, args]) => (args && 'color' in args ? args.paths : []))).toEqual([A]);

  unreadable = [A, B];
  forgetLibraryChanges();
  await press(() => rateMedia([A, B], 5));
  expect(useLibraryHistory.getState().past).toEqual([]);
  expect(useLibraryStore.getState().imageList[0]).toMatchObject({ flag: ImageFlag.Reject, label: 'red' });
});

it('leaves out a clip that was deleted since', async () => {
  await press(() => rateMedia([A, B], 4));
  noteGonePhotos([B]);
  await press(undoInProject);
  expect([disk[A].rating, disk[B].rating]).toEqual([2, 4]);
});

it('Ctrl+Z while the stars are still being saved takes them back', async () => {
  const before = structuredClone(disk);
  await press(() => name('One'));
  await later();
  let open = () => {};
  gate = new Promise((resolve) => (open = resolve));
  await press(() => rateMedia([A, B], 4));
  await press(undoInProject);
  open();
  await settle();
  expect(disk).toEqual(before);
  expect(current()).toBe('One');
});

it('waits for a rename: Ctrl+Z drops the stars, without it they go to the new name', async () => {
  const moved = '/clips/new.MP4';
  let end = () => {};
  const release = startRename({ [B]: moved });
  void holdRatings(new Promise<void>((resolve) => (end = resolve)));
  await press(() => rateMedia([B], 4));
  await press(() => flagMedia([B], null));
  expect(projectEditHistory()?.canUndo).toBe(true);
  await press(undoInProject);
  expect(invoke).not.toHaveBeenCalledWith(Invokes.SetRatingForPaths, expect.anything());
  release();
  noteNewNames((path) => (path === B ? moved : path), [moved]);
  disk = { [A]: disk[A], [moved]: disk[B] };
  end();
  await settle();
  expect(disk[moved]).toEqual({ rating: 4, flag: ImageFlag.Pick, label: null });
  await press(undoInProject);
  expect(disk[moved].rating).toBe(1);
});
