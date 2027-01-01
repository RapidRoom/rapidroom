// @vitest-environment jsdom
// #1194: one photo of a selection can't be saved. The others keep the new value and one undo step.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { rateMedia } from '../../components/video/mediaPool/poolMetadata';
import { useLibraryStore } from '../../store/useLibraryStore';
import { listWork } from '../../test/listWork';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { setPhotoFlags } from '../../utils/libraryOps';
import { forgetLibraryChanges, nextLibraryUndo, undoLibraryChange } from '../../utils/libraryUndo';
import { editKeywords, useLibraryActions } from '../useLibraryActions';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, v?: { failed?: number; total?: number; error?: string }) =>
      v?.failed ? `${key} ${v.failed}/${v.total} ${v.error}` : key,
    language: 'en',
  },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: vi.fn(() => false), error: vi.fn(), success: vi.fn(), info: vi.fn() }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ALL = ['/a.raw', '/b.raw', '/c.raw'];
const refuseB = (args?: Record<string, unknown>) =>
  (args!.paths as string[]).filter((path) => path === '/b.raw').map((path) => ({ path, reason: 'damaged' }));
const calls = (command: Invokes) => invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
const shown = <K extends keyof ImageFile>(key: K) =>
  useLibraryStore.getState().imageList.map((image) => image[key] ?? null);
const ratings = () => ALL.map((path) => useLibraryStore.getState().imageRatings[path]);
const settle = () => act(async () => {});
const MESSAGE = 'library.photosUnsaved 1/3 b.raw: damaged';

let root: Root;
let actions: ReturnType<typeof useLibraryActions>;
beforeEach(async () => {
  resetTauriMock();
  forgetLibraryChanges();
  vi.mocked(toast.error).mockClear();
  for (const command of [
    Invokes.SetRatingForPaths,
    Invokes.SetFlagForPaths,
    Invokes.SetColorLabelForPaths,
    Invokes.AddKeywordsForPaths,
    Invokes.RemoveKeywordsForPaths,
  ]) {
    mockCommand(command, refuseB);
  }
  useLibraryStore.setState({
    imageList: ALL.map((path) => ({ path, flag: null, tags: [], label: null, keywords: [] }) as unknown as ImageFile),
    imageRatings: { '/a.raw': 1, '/b.raw': 2, '/c.raw': 0 },
    multiSelectedPaths: [],
    libraryActivePath: null,
  });
  function Harness() {
    actions = useLibraryActions();
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});
afterEach(() => act(async () => root.unmount()));

it('keeps the stars of the photos that were saved, and undoes only those', async () => {
  actions.handleRate(4, ALL);
  expect(ratings()).toEqual([4, 4, 4]);
  await settle();
  expect(ratings()).toEqual([4, 2, 4]);
  expect(toast.error).toHaveBeenCalledExactlyOnceWith(MESSAGE);
  invoke.mockClear();
  await act(() => undoLibraryChange());
  expect(ratings()).toEqual([1, 2, 0]);
  expect(calls(Invokes.SetRatingForPaths).flatMap((args) => args!.paths)).toEqual(['/a.raw', '/c.raw']);
  expect(nextLibraryUndo()).toBeNull();
});

it('keeps flags and labels, also below an action that still waits', async () => {
  actions.handleSetFlag(ImageFlag.Reject, ALL);
  actions.handleRate(5, ['/b.raw', '/c.raw']);
  actions.handleSetColorLabel('red', ALL);
  await settle();
  // The stars took the reject of /c.raw away, and /b.raw kept everything it had.
  expect(shown('flag')).toEqual([ImageFlag.Reject, null, null]);
  expect(ratings()).toEqual([1, 2, 5]);
  expect(shown('label')).toEqual(['red', null, 'red']);
  expect(toast.error).toHaveBeenCalledTimes(3);
});

it('has no undo step for an action that changed nothing', async () => {
  useLibraryStore.setState({ imageRatings: { '/a.raw': 4, '/b.raw': 2 } });
  actions.handleRate(4, ['/b.raw', '/a.raw']);
  await settle();
  expect(nextLibraryUndo()).toBeNull();
});

it('keeps keywords, duplicate decisions and media pool stars of the photos that were saved', async () => {
  await editKeywords(ALL, { add: [['Sea']] });
  expect(shown('keywords')).toEqual([[['Sea']], [], [['Sea']]]);
  expect(toast.error).toHaveBeenLastCalledWith(MESSAGE);
  await setPhotoFlags(
    ALL.map((path) => ({ path, flag: ImageFlag.Pick })),
    'Keep',
  );
  expect(shown('flag')).toEqual([ImageFlag.Pick, null, ImageFlag.Pick]);
  expect(toast.error).toHaveBeenLastCalledWith(MESSAGE);
  rateMedia(ALL, 5);
  await settle();
  expect(ratings()).toEqual([5, 2, 5]);
  expect(toast.error).toHaveBeenLastCalledWith(MESSAGE);
});

it('goes through a large selection a few times when half of it could not be saved', async () => {
  const count = 2000;
  const paths = Array.from({ length: count }, (_, i) => `/photos/DSC${i}.ARW`);
  const failed = paths.slice(count / 2);
  useLibraryStore.setState({ imageList: paths.map((path) => ({ path, flag: null }) as ImageFile), imageRatings: {} });
  mockCommand(Invokes.SetRatingForPaths, () => failed.map((path) => ({ path, reason: 'share is gone' })));
  const work = await listWork(async () => {
    actions.handleRate(4, paths);
    await settle();
  });
  expect(work).toBeLessThan(count * 150);
  invoke.mockClear();
  await act(() => undoLibraryChange());
  expect(calls(Invokes.SetRatingForPaths).flatMap((args) => args!.paths)).toEqual(paths.slice(0, count / 2));
});
