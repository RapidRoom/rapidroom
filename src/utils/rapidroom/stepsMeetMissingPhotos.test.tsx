// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { toast } from 'react-toastify';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore, JobKind } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import { forgetLibraryChanges, recordLibraryChange, redoLibraryChange, undoLibraryChange } from '../libraryUndo';
import { moveFiles, moveFolder, setPhotoFlags } from '../libraryOps';
import { holdPhotoWrites } from '../photoWriteQueue';
import { editKeywords } from '../../hooks/useLibraryActions';
import { sendBatchEdit } from './batchEdits';
import { pasteFiles } from './pasteFiles';
import { runWhenRead } from './pendingValues';
import { pasteLocation, removeLocation, setLocation, useCopiedLocation } from './photoLocations';
import { renamePhotos } from './renameSteps';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, v?: { action?: string; message?: string; count?: number; names?: string; number?: number }) => {
      if (v?.names) return `${key} ${v.number} ${v.names}`;
      return v?.message ? `${v.message} ${key} ${v.count}` : `${key} ${v?.action ?? ''}`;
    },
    language: 'en',
  },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: vi.fn(() => false), error: vi.fn(), success: vi.fn(), info: vi.fn() }),
}));
const gps = { lat: 1, lon: 2, alt: null };
const locationStep = { from: { gps, removed: false }, to: { gps: null, removed: false } };
const calls = (c: Invokes) => invoke.mock.calls.filter(([x]) => x === c).map(([, a]) => a);
const image = (path: string) => ({ path, tags: null, flag: null }) as unknown as ImageFile;

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  noteNewPhotos(['/a.raw', '/b.raw']);
  mockCommand(Invokes.SetFlagForPaths, () => undefined);
  mockCommand(Invokes.SetLocationForPaths, (args) =>
    Object.fromEntries((args!.paths as string[]).map((p) => [p, locationStep])),
  );
  mockCommand(Invokes.RestorePlaces, (args) => ({
    restored: Object.keys(args!.steps as object),
    changed: [],
    unsaved: [],
  }));
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ revision: 1, tree: [] }));
  mockCommand('photo_stamps', () => ({}));
  mockCommand(Invokes.AddKeywordsForPaths, () => undefined);
  mockCommand(Invokes.RemoveKeywordsForPaths, () => undefined);
  useUIStore.setState({ activeView: 'library', libraryRefreshHandler: null });
  useLibraryStore.setState({
    imageList: [image('/a.raw'), image('/b.raw')],
    imageRatings: {},
    multiSelectedPaths: [],
    libraryActivePath: null,
  });
});
const drop = (path: string) => {
  noteGonePhotos([path]);
  useLibraryStore.setState(({ imageList }) => ({ imageList: imageList.filter((i) => i.path !== path) }));
};

it.each(['set', 'paste', 'remove'])(
  'Undo of %s names a changed location and leaves the earlier step alone',
  async (action) => {
    const path = '/a.raw';
    const earlier = vi.fn(async () => {});
    recordLibraryChange({ label: 'earlier', undo: earlier, redo: earlier });
    const from = action === 'remove' ? { gps: null, removed: true } : { gps, removed: false };
    const to = { gps: { lat: 3, lon: 4 }, removed: false };
    mockCommand(Invokes.SetLocationForPaths, () => ({ [path]: { from, to } }));
    mockCommand(Invokes.RestorePlaces, () => ({ changed: [path], restored: [], unsaved: [] }));
    if (action === 'remove') await removeLocation([path]);
    else if (action === 'paste') {
      useCopiedLocation.setState({ gps: { lat: 1, lon: 2 } });
      await pasteLocation([path]);
      useCopiedLocation.setState({ gps: null });
    } else await setLocation({ lat: 1, lon: 2 }, [path]);
    await undoLibraryChange();
    expect(calls(Invokes.RestorePlaces)).toEqual([{ steps: { [path]: { from, to } } }]);
    expect(toast.info).toHaveBeenCalledWith('photoLocation.from.changed 1 a.raw');
    expect(earlier).not.toHaveBeenCalled();
    await redoLibraryChange();
    expect(calls(Invokes.SetLocationForPaths)).toHaveLength(1);
    expect(calls(Invokes.RestorePlaces)).toHaveLength(1);
  },
);

it('Undo takes back a location that it could not save the time before, and one of a photo that came back', async () => {
  vi.spyOn(console, 'error').mockImplementation(() => {});
  noteNewPhotos(['/c.raw']);
  const asked = () => Object.keys((calls(Invokes.RestorePlaces).at(-1) as { steps: object }).steps);
  await setLocation(gps as never, ['/a.raw', '/b.raw', '/c.raw']);
  drop('/c.raw');
  mockCommand(Invokes.RestorePlaces, () => ({
    restored: ['/a.raw'],
    changed: [],
    unsaved: [{ path: '/b.raw', reason: 'Permission denied' }],
  }));
  await undoLibraryChange();
  expect(asked()).toEqual(['/a.raw', '/b.raw']);
  noteNewPhotos(['/c.raw']);
  mockCommand(Invokes.RestorePlaces, (args) => ({
    restored: Object.keys(args!.steps as object),
    changed: [],
    unsaved: [],
  }));
  await redoLibraryChange();
  expect(asked()).toEqual(['/a.raw']);
  await undoLibraryChange();
  expect(asked()).toEqual(['/a.raw', '/b.raw', '/c.raw']);
});

it('undo of a location leaves a deleted photo alone', async () => {
  await setLocation(gps as never, ['/a.raw', '/b.raw']);
  drop('/a.raw');
  await undoLibraryChange();
  expect(calls(Invokes.RestorePlaces)).toEqual([{ steps: { '/b.raw': locationStep } }]);
});
it('redo of a location leaves a deleted photo alone', async () => {
  await setLocation(gps as never, ['/a.raw', '/b.raw']);
  await undoLibraryChange();
  drop('/a.raw');
  await redoLibraryChange();
  expect(calls(Invokes.RestorePlaces).at(-1)).toEqual({
    steps: { '/b.raw': { from: locationStep.to, to: locationStep.from } },
  });
});
it('undo of Keep and Reject leaves deleted duplicates alone', async () => {
  await setPhotoFlags(
    [
      { path: '/a.raw', flag: ImageFlag.Reject },
      { path: '/b.raw', flag: ImageFlag.Pick },
    ],
    'x',
  );
  drop('/a.raw');
  invoke.mockClear();
  await undoLibraryChange();
  expect(calls(Invokes.SetFlagForPaths)).toEqual([{ paths: ['/b.raw'], flag: null }]);
});
it('a copy made during a slow move stays in the clipboard', async () => {
  let finish = (_: unknown) => {};
  mockCommand(Invokes.MoveFiles, () => new Promise((r) => (finish = r)));
  useProcessStore.setState({ copiedFilePaths: ['/a.raw'] });
  const paste = pasteFiles(JobKind.Move as never, '/dest');
  await vi.waitFor(() => expect(calls(Invokes.MoveFiles)).toHaveLength(1));
  useProcessStore.setState({ copiedFilePaths: ['/b.raw'] });
  finish({ moved: { '/a.raw': '/dest/a.raw' }, transferred: 1, skipped: [], failed: [] });
  await paste;
  expect(useProcessStore.getState().copiedFilePaths).toEqual(['/b.raw']);
});
it('with no photo left, says so and takes the step before', async () => {
  await setPhotoFlags([{ path: '/b.raw', flag: ImageFlag.Pick }], 'x');
  await setLocation(gps as never, ['/a.raw']);
  drop('/a.raw');
  invoke.mockClear();
  await undoLibraryChange();
  expect(calls(Invokes.RestorePlaces)).toEqual([]);
  expect(calls(Invokes.SetFlagForPaths)).toEqual([{ paths: ['/b.raw'], flag: null }]);
});
it('undo of a keyword leaves a deleted photo alone', async () => {
  mockCommand(Invokes.AddKeywordsForPaths, () => undefined);
  mockCommand(Invokes.RemoveKeywordsForPaths, () => undefined);
  await editKeywords(['/a.raw', '/b.raw'], { add: [['Sea']] });
  drop('/a.raw');
  await undoLibraryChange();
  expect(calls(Invokes.RemoveKeywordsForPaths)).toEqual([expect.objectContaining({ paths: ['/b.raw'] })]);
});

const olderStep = () => {
  const older = { label: 'older', undo: vi.fn(async () => {}), redo: async () => {} };
  recordLibraryChange(older, Date.now() - 1000);
  return older;
};
it('an undo pressed while a folder moves takes the move back, not the step before', async () => {
  const older = olderStep();
  let finish = (_: string) => {};
  mockCommand(Invokes.MoveFolder, () => new Promise((done) => (finish = done as typeof finish)));
  const move = moveFolder('/from/trip', '/to');
  await vi.waitFor(() => expect(calls(Invokes.MoveFolder)).toHaveLength(1));
  const undo = undoLibraryChange();
  mockCommand(Invokes.MoveFolder, () => '/from/trip');
  finish('/to/trip');
  await Promise.all([move, undo]);
  expect(calls(Invokes.MoveFolder).at(-1)).toEqual({ path: '/to/trip', destination: '/from' });
  expect(older.undo).not.toHaveBeenCalled();
});
it('an undo pressed while photos move takes the move back, not the step before', async () => {
  const older = olderStep();
  let finish = (_: unknown) => {};
  mockCommand(Invokes.MoveFiles, () => new Promise((done) => (finish = done)));
  mockCommand(Invokes.VideoExistingFiles, () => ['/dest/a.raw']);
  const move = moveFiles(['/a.raw'], '/dest');
  await vi.waitFor(() => expect(calls(Invokes.MoveFiles)).toHaveLength(1));
  const undo = undoLibraryChange();
  mockCommand(Invokes.MoveFiles, () => ({ moved: { '/dest/a.raw': '/a.raw' }, error: null }));
  finish({ moved: { '/a.raw': '/dest/a.raw' }, error: null });
  await Promise.all([move, undo]);
  expect(calls(Invokes.MoveFiles)).toHaveLength(2);
  expect(older.undo).not.toHaveBeenCalled();
});
it('a move given while names shift takes the photo that was chosen, not the one that has its old name now', async () => {
  let finish = (_: unknown) => {};
  const changes = [
    { from: '/b.raw', to: '/c.raw' },
    { from: '/a.raw', to: '/b.raw' },
  ];
  mockCommand(Invokes.RenameFiles, () => new Promise((done) => (finish = done)));
  mockCommand(Invokes.MoveFiles, () => ({ moved: { '/c.raw': '/dest/c.raw' }, error: null }));
  useUIStore.setState({
    libraryRefreshHandler: (async () =>
      useLibraryStore.setState({ imageList: [image('/b.raw'), image('/c.raw')] })) as never,
  });
  const rename = renamePhotos(['/a.raw', '/b.raw'], 'x', {} as never);
  await vi.waitFor(() => expect(calls(Invokes.RenameFiles)).toHaveLength(1));
  const move = moveFiles(['/b.raw'], '/dest');
  finish({ files: changes, images: changes });
  await Promise.all([rename, move]);
  expect(calls(Invokes.MoveFiles)).toEqual([expect.objectContaining({ sourcePaths: ['/c.raw'] })]);
});
it('a location given while a photo is renamed is undone under the new name, before the rename', async () => {
  let finish = (_: unknown) => {};
  const change = { from: '/a.raw', to: '/x.raw' };
  mockCommand(Invokes.RenameFiles, () => new Promise((done) => (finish = done)));
  useUIStore.setState({
    libraryRefreshHandler: (async () =>
      useLibraryStore.setState({ imageList: [image('/x.raw'), image('/b.raw')] })) as never,
  });
  const rename = renamePhotos(['/a.raw'], 'x', {} as never);
  await vi.waitFor(() => expect(calls(Invokes.RenameFiles)).toHaveLength(1));
  await new Promise((resume) => setTimeout(resume, 5));
  const located = setLocation(gps as never, ['/a.raw']);
  finish({ files: [change], images: [change] });
  await Promise.all([rename, located]);
  expect(calls(Invokes.SetLocationForPaths)).toEqual([{ paths: ['/x.raw'], gps }]);
  await undoLibraryChange();
  expect(calls(Invokes.RestorePlaces)).toEqual([{ steps: { '/x.raw': locationStep } }]);
});
it('sends no batch when all its photos were deleted while it waited', async () => {
  const { release } = holdPhotoWrites(() => true);
  const send = vi.fn(async () => {});
  const sent = sendBatchEdit(null, ['/a.raw', '/b.raw'], send);
  release(() => null);
  await sent;
  expect(send).not.toHaveBeenCalled();
});
it('undo says how many photos were left out because they are gone', async () => {
  const shown = () => (vi.mocked(toast).mock.calls.at(-1)![0] as { props: { message: string } }).props.message;
  const actions = [
    () => setLocation(gps as never, ['/a.raw', '/b.raw']),
    () => editKeywords(['/a.raw', '/b.raw'], { add: [['Sea']] }),
    () =>
      setPhotoFlags(
        ['/a.raw', '/b.raw'].map((path) => ({ path, flag: ImageFlag.Pick })),
        'x',
      ),
  ];
  for (const act of actions) {
    noteNewPhotos(['/a.raw']);
    useLibraryStore.setState({ imageList: [image('/a.raw'), image('/b.raw')] });
    await act();
    await undoLibraryChange();
    expect(shown()).not.toContain('leftOut');
    await redoLibraryChange();
    drop('/a.raw');
    await undoLibraryChange();
    expect(shown()).toMatch(/undone .*leftOut 1$/);
  }
});
it('each undo pressed while photos move takes its own step, also one that still waits for the move', async () => {
  const older = olderStep();
  let finish = (_: unknown) => {};
  mockCommand(Invokes.MoveFiles, () => new Promise((done) => (finish = done)));
  mockCommand(Invokes.VideoExistingFiles, () => ['/dest/a.raw']);
  const move = moveFiles(['/a.raw'], '/dest');
  await vi.waitFor(() => expect(calls(Invokes.MoveFiles)).toHaveLength(1));
  const later = () => new Promise((resume) => setTimeout(resume, 5));
  await later();
  const waited = vi.fn();
  expect(runWhenRead(['/a.raw'], waited)).toBe(true);
  await later();
  const newest = { label: 'newest', undo: vi.fn(async () => {}), redo: async () => {} };
  recordLibraryChange(newest);
  const undos = [undoLibraryChange(), undoLibraryChange()];
  finish({ moved: { '/a.raw': '/dest/a.raw' }, error: null });
  await Promise.all([move, ...undos]);
  await later();
  expect(newest.undo).toHaveBeenCalledTimes(1);
  expect(waited).not.toHaveBeenCalled();
  expect(calls(Invokes.MoveFiles)).toHaveLength(1);
  expect(older.undo).not.toHaveBeenCalled();
});
