// @vitest-environment jsdom
// #1194: undo and messages when one photo of a selection can't be saved, now or at the undo.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import IptcEditor from '../../components/panel/right/IptcEditor';
import { useLibraryStore } from '../../store/useLibraryStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { libraryMetadataWritesSaved } from '../../utils/libraryMetadataWrites';
import { setPhotoFlags } from '../../utils/libraryOps';
import { forgetLibraryChanges, nextLibraryUndo, redoLibraryChange, undoLibraryChange } from '../../utils/libraryUndo';
import { editKeywords, useLibraryActions } from '../useLibraryActions';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, v?: { failed?: number; total?: number; error?: string; count?: number }) =>
      v?.failed ? `${key} ${v.failed}/${v.total} ${v.error}` : v?.count ? `${key} ${v.count}` : key,
    language: 'en',
  },
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: vi.fn(() => false), error: vi.fn(), success: vi.fn(), info: vi.fn() }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ALL = ['/a.raw', '/b.raw', '/c.raw'];
/** Like the app: a list of the unsaved ones, or an error when none was saved. */
const disk = (write: (path: string, args: Record<string, unknown>) => void) => (args?: Record<string, unknown>) => {
  const paths = args!.paths as string[];
  const failed = paths.filter((path) => damaged && path === '/b.raw');
  if (failed.length === paths.length) throw 'damaged';
  paths.filter((path) => !failed.includes(path)).forEach((path) => write(path, args!));
  return failed.map((path) => ({ path, reason: 'damaged' }));
};
const settle = () => act(async () => void (await new Promise((done) => setTimeout(done, 20))));
const errors = () => vi.mocked(toast.error).mock.calls.map(([text]) => text);
let root: Root;
let actions: ReturnType<typeof useLibraryActions>;
const flags: Record<string, unknown> = {};
const titles: Record<string, string> = {};
let damaged = true;
beforeEach(async () => {
  resetTauriMock();
  damaged = true;
  forgetLibraryChanges();
  vi.mocked(toast.error).mockClear();
  Object.assign(flags, { '/a.raw': null, '/b.raw': ImageFlag.Reject, '/c.raw': ImageFlag.Pick });
  Object.assign(titles, { '/a.raw': 'A', '/b.raw': 'B', '/c.raw': 'C' });
  mockCommand(
    Invokes.SetFlagForPaths,
    disk((path, args) => (flags[path] = args.flag)),
  );
  mockCommand(
    Invokes.SetRatingForPaths,
    disk(() => {}),
  );
  mockCommand(
    Invokes.AddKeywordsForPaths,
    disk(() => {}),
  );
  mockCommand(
    Invokes.RemoveKeywordsForPaths,
    disk(() => {}),
  );
  mockCommand(
    Invokes.SetMetaForPaths,
    disk((path, args) => (titles[path] = (args.patch as { title: string }).title)),
  );
  mockCommand(Invokes.LoadMetaForPaths, (args) => ({
    metas: Object.fromEntries((args!.paths as string[]).map((path) => [path, { title: titles[path] }])),
    unread: [],
  }));
  useLibraryStore.setState({
    imageList: ALL.map(
      (path) => ({ path, flag: flags[path], tags: [], label: null, keywords: [] }) as unknown as ImageFile,
    ),
    imageRatings: { '/a.raw': 1, '/b.raw': 2, '/c.raw': 0 },
    multiSelectedPaths: [],
    libraryActivePath: null,
  });
  function Harness() {
    actions = useLibraryActions();
    return createElement(IptcEditor, { targetPaths: ALL });
  }
  const host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  await act(async () => root.render(createElement(Harness)));
  await settle();
});
afterEach(() => act(async () => root.unmount()));

it('undoes a duplicate decision for the photos that were saved', async () => {
  await setPhotoFlags(
    ALL.map((path) => ({ path, flag: ImageFlag.Pick })),
    'Keep',
  );
  expect(flags).toEqual({ '/a.raw': ImageFlag.Pick, '/b.raw': ImageFlag.Reject, '/c.raw': ImageFlag.Pick });
  await act(() => undoLibraryChange());
  expect(flags).toEqual({ '/a.raw': null, '/b.raw': ImageFlag.Reject, '/c.raw': ImageFlag.Pick });
  expect(useLibraryStore.getState().imageList.map(({ flag }) => flag)).toEqual([
    null,
    ImageFlag.Reject,
    ImageFlag.Pick,
  ]);
});

const enterTitle = async (title: string) => {
  const input = document.querySelector('input')!;
  await act(async () => {
    input.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, title);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => input.blur());
  await settle();
};

it('gives the others a title, and names the photo, when the texts of one can not be read', async () => {
  const unread = [{ path: '/b.raw', reason: 'no answer' }];
  mockCommand(Invokes.LoadMetaForPaths, () => ({
    metas: { '/a.raw': { title: 'A' }, '/c.raw': { title: 'C' } },
    unread,
  }));
  // It can be read again by now: without its old title, Undo would leave it empty.
  mockCommand(Invokes.SetMetaForPaths, (args) => {
    (args!.paths as string[]).forEach((path) => (titles[path] = (args!.patch as { title: string }).title));
    return [];
  });
  await enterTitle('New');
  expect(titles).toEqual({ '/a.raw': 'New', '/b.raw': 'B', '/c.raw': 'New' });
  expect(errors()).toEqual(['library.photosUnsaved 1/3 b.raw: no answer']);
  await act(() => undoLibraryChange());
  expect(titles).toEqual({ '/a.raw': 'A', '/b.raw': 'B', '/c.raw': 'C' });
  await act(() => redoLibraryChange());
  expect(titles).toEqual({ '/a.raw': 'New', '/b.raw': 'B', '/c.raw': 'New' });
  expect(errors()).toHaveLength(1);
});

it('says so when the texts of no photo can be read', async () => {
  mockCommand(Invokes.LoadMetaForPaths, () => ({
    metas: {},
    unread: ALL.map((path) => ({ path, reason: 'no answer' })),
  }));
  await enterTitle('New');
  expect(errors()).toEqual(['library.photosUnsaved 3/3 a.raw, b.raw, & c.raw: no answer']);
  expect(nextLibraryUndo()).toBeNull();
});

it('counts a photo whose texts can not be read when none of the others was saved either', async () => {
  mockCommand(Invokes.LoadMetaForPaths, () => ({
    metas: { '/a.raw': { title: 'A' }, '/c.raw': { title: 'C' } },
    unread: [{ path: '/b.raw', reason: 'no answer' }],
  }));
  mockCommand(Invokes.SetMetaForPaths, () => {
    throw 'disk full';
  });
  await enterTitle('New');
  expect(errors()).toEqual(['library.photosUnsaved 3/3 a.raw & c.raw: disk full']);
  expect(nextLibraryUndo()).toBeNull();
});

it('undoes a title for the photos that were saved', async () => {
  await enterTitle('New');
  expect(titles).toEqual({ '/a.raw': 'New', '/b.raw': 'B', '/c.raw': 'New' });
  expect(nextLibraryUndo()).not.toBeNull();
  await act(() => undoLibraryChange());
  expect(titles).toEqual({ '/a.raw': 'A', '/b.raw': 'B', '/c.raw': 'C' });
});

it('says once that a photo did not get its keywords', async () => {
  await editKeywords(ALL, { add: [['Sea'], ['Sky'], ['Sun'], ['Sand']] });
  expect(errors()).toEqual(['library.photosUnsaved 1/3 b.raw: damaged']);
});

it('counts stack members that are not in the list', async () => {
  mockCommand(Invokes.SetRatingForPaths, () => [{ path: '/member.raw', reason: 'damaged' }]);
  actions.handleRate(4, ['/a.raw']);
  await settle();
  expect(errors()).toEqual(['library.photosUnsaved 1/2 member.raw: damaged']);
});

it('undoes the removal of a keyword that the damaged photo had from the AI', async () => {
  useLibraryStore.setState((state) => ({
    imageList: state.imageList.map((image) => ({
      ...image,
      keywords: [['Sea']],
      tags: ['user:Sea'],
      from_ai: image.path === '/b.raw' ? [['Sea']] : [],
    })),
  }));
  await editKeywords(ALL, { remove: [['Sea']] });
  await act(() => undoLibraryChange());
  expect(useLibraryStore.getState().imageList.map(({ keywords }) => keywords?.length)).toEqual([1, 1, 1]);
});

it('counts only the photos that were saved, and says nothing more about the other', async () => {
  actions.handleRate(5, ALL);
  await settle();
  expect(nextLibraryUndo()?.label).toBe('library.navigator.actions.rating 2');
  await editKeywords(ALL, { add: [['Sea']] });
  expect(nextLibraryUndo()?.label).toBe('library.navigator.actions.assignKeyword 2');
  expect(errors()).toHaveLength(2);
  await act(() => undoLibraryChange());
  await act(() => undoLibraryChange());
  expect(errors()).toHaveLength(2);
});

it('redo gives the others their values back after an undo that failed for one photo', async () => {
  const ratings = () => ALL.map((path) => useLibraryStore.getState().imageRatings[path]);
  damaged = false;
  actions.handleRate(4, ALL);
  await settle();
  damaged = true;
  await act(() => undoLibraryChange());
  // Each photo had another rating, so the one that fails is a write of its own.
  expect(ratings()).toEqual([1, 4, 0]);
  expect(errors()).toEqual(['library.photosUnsaved 1/3 b.raw: damaged']);
  damaged = false;
  await act(() => redoLibraryChange());
  expect(ratings()).toEqual([4, 4, 4]);
});

it('keeps the step of an undo that changed no photo', async () => {
  damaged = false;
  actions.handleRate(4, ['/b.raw']);
  await settle();
  damaged = true;
  const change = nextLibraryUndo();
  await act(() => undoLibraryChange());
  expect(nextLibraryUndo()).toBe(change);
  expect(errors()).toEqual(['library.photoUnsaved']);
});

it.each([
  ['a title', Invokes.SetMetaForPaths, () => enterTitle('New')],
  ['a lens', Invokes.UpdateExifFields, () => actions.handleUpdateExif(ALL, { LensModel: 'X' })],
])('a rename waits for %s that is being written', async (_what, command, give) => {
  let end = () => {};
  mockCommand(command, () => new Promise((resolve) => (end = () => resolve([]))));
  const given = give();
  await settle();
  let isSaved = false;
  const saved = libraryMetadataWritesSaved((path) => path === ALL[0]).then(() => (isSaved = true));
  await settle();
  expect(isSaved).toBe(false);
  end();
  await act(async () => void (await Promise.all([given, saved])));
});
