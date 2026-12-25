// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore, JobKind } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import { forgetLibraryChanges, redoLibraryChange, undoLibraryChange } from '../libraryUndo';
import { setPhotoFlags } from '../libraryOps';
import { editKeywords } from '../../hooks/useLibraryActions';
import { pasteFiles } from './pasteFiles';
import { setLocation } from './photoLocations';
import { renamePhotos } from './renameSteps';

vi.mock('i18next', () => ({
  default: { t: (key: string, v?: { action?: string }) => `${key} ${v?.action ?? ''}`, language: 'en' },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: vi.fn(() => false), error: vi.fn(), success: vi.fn(), info: vi.fn() }),
}));
const gps = { lat: 1, lon: 2, alt: null };
const calls = (c: Invokes) => invoke.mock.calls.filter(([x]) => x === c).map(([, a]) => a);
const image = (path: string) => ({ path, tags: null, flag: null }) as unknown as ImageFile;

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  noteNewPhotos(['/a.raw', '/b.raw']);
  mockCommand(Invokes.SetFlagForPaths, () => undefined);
  mockCommand(Invokes.SetLocationForPaths, (args) =>
    Object.fromEntries((args!.paths as string[]).map((p) => [p, { gps: null, removed: false }])),
  );
  mockCommand(Invokes.RestoreLocations, () => undefined);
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

it('undo of a location leaves a deleted photo alone', async () => {
  await setLocation(gps as never, ['/a.raw', '/b.raw']);
  drop('/a.raw');
  await undoLibraryChange();
  expect(calls(Invokes.RestoreLocations)).toEqual([{ locations: { '/b.raw': { gps: null, removed: false } } }]);
});
it('redo of a location leaves a deleted photo alone', async () => {
  await setLocation(gps as never, ['/a.raw', '/b.raw']);
  await undoLibraryChange();
  drop('/a.raw');
  await redoLibraryChange();
  expect(calls(Invokes.SetLocationForPaths).at(-1)).toEqual({ paths: ['/b.raw'], gps });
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
  expect(calls(Invokes.RestoreLocations)).toEqual([]);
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
const renameWhileListing = async (meanwhile: () => void) => {
  let loaded = () => {};
  const refresh = vi.fn(() => new Promise<void>((done) => (loaded = done)));
  useUIStore.setState({ libraryRefreshHandler: refresh as never });
  useLibraryStore.setState({ libraryActivePath: '/a.raw', multiSelectedPaths: ['/a.raw'] });
  const change = { from: '/a.raw', to: '/x.raw' };
  mockCommand(Invokes.RenameFiles, () => ({ files: [change], images: [change] }));
  const rename = renamePhotos(['/a.raw'], 'x', {} as never);
  await vi.waitFor(() => expect(refresh).toHaveBeenCalled());
  // The new listing has no photo with the old name.
  useLibraryStore.setState({ libraryActivePath: null, multiSelectedPaths: [] });
  meanwhile();
  loaded();
  await rename;
  return useLibraryStore.getState().multiSelectedPaths;
};
it('keeps what the user selects while the folder loads after a rename', async () => {
  expect(await renameWhileListing(() => useLibraryStore.setState({ multiSelectedPaths: ['/b.raw'] }))).toEqual([
    '/b.raw',
  ]);
  expect(await renameWhileListing(() => {})).toEqual(['/x.raw']);
});
