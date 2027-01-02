// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import CullingModal from '../../components/modals/CullingModal';
import DuplicatesModal from '../../components/modals/DuplicatesModal';
import { editKeywords, useLibraryActions } from '../../hooks/useLibraryActions';
import { useFileOperations } from '../../hooks/useFileOperations';
import { computeCurrentSortedLibrary } from '../../hooks/useSortedLibrary';
import { useLibraryStore } from '../../store/useLibraryStore';
import { paintKeyword, setPainter, toggleKeyword } from '../../store/useOrganizeStore';
import { useUIStore } from '../../store/useUIStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { FlagStatus, ImageFlag, type ImageFile } from '../../types/library';
import { assignKeyword, setPhotoFlags } from '../libraryOps';
import { canUndoLibraryChange, forgetLibraryChanges, undoLibraryChange } from '../libraryUndo';
import { guardPendingValues, usePendingValues } from './pendingValues';
import { setLocation } from './photoLocations';

vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    isActive: vi.fn(() => false),
    dismiss: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
    update: vi.fn(),
    warning: vi.fn(),
  }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibrary = useLibraryStore.getState();
const initialUI = useUIStore.getState();

const image = (path: string, values: Partial<ImageFile> = {}): ImageFile => ({
  flag: null,
  group_id: null,
  is_edited: false,
  is_raw: true,
  keywords: [],
  modified: 1,
  path,
  rating: 0,
  ...values,
});

/** What the files hold; the backend answers from here when the test lets it. */
let disk: Record<string, Partial<ImageFile>>;
let requests: { paths: string[]; complete: unknown; answer: () => Promise<void> }[];

const open = (folder: string, paths: string[]) =>
  useLibraryStore.setState({
    currentFolderPath: folder,
    imageList: paths.map((path) => image(path, { is_pending: true })),
    imageRatings: {},
  });

const flush = () => act(async () => void (await new Promise((resolve) => setTimeout(resolve, 0))));
const answerNext = async () => {
  await requests.shift()!.answer();
  await flush();
};
const answerAll = async () => {
  while (requests.length > 0) await answerNext();
};
const shown = (path: string) => {
  const { imageList, imageRatings } = useLibraryStore.getState();
  return { ...imageList.find((entry) => entry.path === path)!, rating: imageRatings[path] ?? 0 };
};
const calls = (command: string) =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([name]) => name === command)
    .map(([, args]) => args as Record<string, unknown>);

const hook = async <T>(use: () => T) => {
  let value!: T;
  const Harness = () => {
    value = use();
    return null;
  };
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  return value;
};

beforeEach(() => {
  resetTauriMock();
  vi.clearAllMocks();
  forgetLibraryChanges();
  requests = [];
  disk = {};
  mockCommand(Invokes.ReadPendingValues, (args) => {
    const { paths, complete } = args as { paths: string[]; complete: unknown };
    const files = () => paths.filter((path) => disk[path]).map((path) => image(path, { ...disk[path], modified: 9 }));
    return new Promise((resolve) =>
      requests.push({
        paths,
        complete,
        answer: async () => resolve(files()),
      }),
    );
  });
  for (const command of [
    Invokes.SetRatingForPaths,
    Invokes.SetFlagForPaths,
    Invokes.SetColorLabelForPaths,
    Invokes.AddKeywordsForPaths,
    Invokes.RemoveKeywordsForPaths,
  ])
    mockCommand(command, () => undefined);
});

afterEach(async () => {
  await answerAll();
  useLibraryStore.setState(initialLibrary, true);
  useUIStore.setState(initialUI, true);
});

describe('photos listed before their values', () => {
  it('are filled in chunks without any user action, and the last request completes the folder', async () => {
    const paths = Array.from({ length: 70 }, (_, i) => `/nas/${String(i).padStart(3, '0')}.ARW`);
    paths.forEach((path) => (disk[path] = { rating: 4, label: 'red', keywords: [['Kyoto']] }));
    open('/nas', paths);
    expect(usePendingValues.getState().reading).toBe(true);
    expect(requests[0]).toMatchObject({ paths: paths.slice(0, 64), complete: null });
    await answerNext();
    expect(shown(paths[0])).toMatchObject({ rating: 4, label: 'red', keywords: [['Kyoto']] });
    expect(shown(paths[0]).is_pending).toBeUndefined();
    expect(requests[0]).toMatchObject({ paths: paths.slice(64), complete: { path: '/nas', recursive: false } });
    await answerNext();
    expect(usePendingValues.getState().reading).toBe(false);
    expect(useLibraryStore.getState().imageList.some((entry) => entry.is_pending)).toBe(false);
  });

  it('keep a change that was made while they were read', async () => {
    disk['/nas/a.ARW'] = { rating: 4, is_edited: false };
    open('/nas', ['/nas/a.ARW']);
    // Pasted adjustments mark the photo as edited; the answer was read before.
    useLibraryStore.setState(({ imageList }) => ({ imageList: [{ ...imageList[0], is_edited: true }] }));
    await answerNext();
    expect(shown('/nas/a.ARW')).toMatchObject({ is_edited: true, is_pending: true });
    disk['/nas/a.ARW'].is_edited = true;
    await answerNext();
    expect(shown('/nas/a.ARW')).toMatchObject({ is_edited: true, rating: 4 });
  });

  it('keep a rating that was set without waiting while they were read', async () => {
    disk['/nas/a.ARW'] = { rating: 1 };
    open('/nas', ['/nas/a.ARW']);
    // The video media pool and Immich set stars directly; the answer on its way is older.
    useLibraryStore.setState({ imageRatings: { '/nas/a.ARW': 4 } });
    await answerNext();
    disk['/nas/a.ARW'] = { rating: 4 };
    await answerAll();
    expect(shown('/nas/a.ARW').rating).toBe(4);
  });

  // #1287: each of these filters, sorts and draws the whole folder again.
  it('come into the list at once for the first photos, and then in few steps', async () => {
    const paths = Array.from({ length: 64 * 30 }, (_, i) => `/nas/${i}.ARW`);
    paths.forEach((path) => (disk[path] = { rating: 4 }));
    open('/nas', paths);
    const steps: number[] = [];
    const stop = useLibraryStore.subscribe(({ imageList }, before) => {
      if (imageList !== before.imageList) steps.push(imageList.filter((entry) => !entry.is_pending).length);
    });
    await answerAll();
    stop();
    expect(steps[0]).toBe(64);
    expect(steps.at(-1)).toBe(paths.length);
    // A slow computer can need a few more than two.
    expect(steps.length).toBeLessThan(10);
  });

  // In a folder of 50,000 photos these took 2.7 s together.
  it('do not make a new set of all unread photos with every request when no action waits', async () => {
    const paths = Array.from({ length: 64 * 30 }, (_, i) => `/nas/${i}.ARW`);
    paths.forEach((path) => (disk[path] = { rating: 4 }));
    let withTheLast = 0;
    const PlainSet = Set;
    vi.stubGlobal(
      'Set',
      class<T> extends PlainSet<T> {
        constructor(values?: Iterable<T> | null) {
          super(values);
          if (Array.isArray(values) && values.includes(paths.at(-1))) withTheLast++;
        }
      },
    );
    open('/nas', paths);
    await answerAll();
    vi.unstubAllGlobals();
    expect(shown(paths.at(-1)!).rating).toBe(4);
    expect(withTheLast).toBeLessThan(10);
  });

  it('do not wait for a later request that hangs', async () => {
    const paths = Array.from({ length: 64 * 3 }, (_, i) => `/nas/${i}.ARW`);
    paths.forEach((path) => (disk[path] = { rating: 4 }));
    open('/nas', paths);
    await answerNext();
    await answerNext();
    await vi.waitFor(() => expect(shown(paths[64]).rating).toBe(4), 3000);
    expect(shown(paths[128]).is_pending).toBe(true);
  });

  it('are asked for again when the same folder is loaded again', async () => {
    open('/nas', ['/nas/a.ARW']);
    await answerAll();
    expect(shown('/nas/a.ARW').is_pending).toBe(true);
    disk['/nas/a.ARW'] = { rating: 4 };
    useLibraryStore.setState({ isViewLoading: true });
    open('/nas', ['/nas/a.ARW']);
    await answerAll();
    expect(shown('/nas/a.ARW').rating).toBe(4);
  });

  it('match no value filter and do not move a rating-sorted grid until all are read', async () => {
    disk = { '/nas/a.ARW': { rating: 0 }, '/nas/b.ARW': { rating: 5 }, '/nas/c.ARW': { rating: 3 } };
    const names = () => computeCurrentSortedLibrary().map((entry) => entry.path.slice(5, 6));
    open('/nas', Object.keys(disk));
    useLibraryStore.getState().setSortCriteria({ key: 'rating', order: 'asc' });
    expect(names()).toEqual(['a', 'b', 'c']);
    for (const filter of [
      { rating: -1 },
      { rating: 0, flagStatus: FlagStatus.Unflagged },
      { rating: 0, colors: ['none'] },
    ]) {
      useLibraryStore.getState().setFilterCriteria(filter);
      expect(names()).toEqual([]);
    }
    useLibraryStore.getState().setFilterCriteria({ rating: 0, flagStatus: FlagStatus.All, colors: [] });
    await answerAll();
    expect(names()).toEqual(['a', 'c', 'b']);
  });
});

describe('actions on photos whose values are not read yet', () => {
  it('toggle and undo from the real values, in the order they were asked for', async () => {
    disk = { '/nas/a.ARW': { rating: 4, flag: ImageFlag.Pick, label: 'red' }, '/nas/b.ARW': { rating: 2 } };
    const actions = await hook(() => useLibraryActions());
    open('/nas', Object.keys(disk));
    actions.handleRate(5, ['/nas/a.ARW']);
    actions.handleRate(2, ['/nas/b.ARW']);
    actions.handleToggleFlag(ImageFlag.Pick, ['/nas/a.ARW']);
    actions.handleSetColorLabel('red', ['/nas/a.ARW']);
    expect(calls(Invokes.SetRatingForPaths)).toEqual([]);
    await answerAll();
    await flush();
    expect(calls(Invokes.SetRatingForPaths)).toEqual([
      { paths: ['/nas/a.ARW'], rating: 5 },
      // The same stars again take them away, as on a photo that is already read.
      { paths: ['/nas/b.ARW'], rating: 0 },
    ]);
    expect(calls(Invokes.SetFlagForPaths)).toEqual([{ paths: ['/nas/a.ARW'], flag: null }]);
    expect(calls(Invokes.SetColorLabelForPaths)).toEqual([{ paths: ['/nas/a.ARW'], color: null }]);
    for (let i = 0; i < 4; i++) await undoLibraryChange();
    await flush();
    expect(shown('/nas/a.ARW')).toMatchObject({ rating: 4, flag: ImageFlag.Pick, label: 'red' });
    expect(shown('/nas/b.ARW').rating).toBe(2);
  });

  it('go on as soon as their own photos are read, in the order they were asked for', async () => {
    const paths = Array.from({ length: 64 * 5 }, (_, i) => `/nas/${i}.ARW`);
    paths.forEach((path) => (disk[path] = { rating: 2 }));
    const actions = await hook(() => useLibraryActions());
    open('/nas', paths);
    await answerNext();
    await answerNext();
    // Read, perhaps not in the list yet: the same stars again take them away at once, whatever the next request does.
    actions.handleRate(2, [paths[100]]);
    await flush();
    expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths: [paths[100]], rating: 0 }]);
    actions.handleRate(5, [paths[310]]);
    actions.handleRate(2, [paths[100], paths[310], paths[319]]);
    useLibraryStore.getState().setFilterCriteria({ rating: 5, flagStatus: FlagStatus.All, colors: [] });
    await flush();
    await answerNext();
    expect(calls(Invokes.SetRatingForPaths)).toHaveLength(1);
    expect(requests[0].paths).toEqual([paths[310]]);
    await answerNext();
    expect(calls(Invokes.SetRatingForPaths)[1]).toEqual({ paths: [paths[310]], rating: 5 });
    expect(computeCurrentSortedLibrary().map(({ path }) => path)).toEqual([paths[310]]);
    // What was asked for by then comes first.
    await answerNext();
    expect(requests[0].paths).toEqual([paths[319]]);
    await answerNext();
    expect(calls(Invokes.SetRatingForPaths)[2]).toEqual({ paths: [paths[100], paths[310], paths[319]], rating: 2 });
    useLibraryStore.getState().setFilterCriteria({ rating: 2 });
    await answerAll();
    expect(computeCurrentSortedLibrary()).toHaveLength(paths.length);
    expect(toast.warning).not.toHaveBeenCalled();
  });

  it('keep the photos that were selected when the key was pressed', async () => {
    disk = { '/nas/a.ARW': { rating: 1 }, '/nas/b.ARW': { rating: 1 } };
    const actions = await hook(() => useLibraryActions());
    open('/nas', Object.keys(disk));
    useLibraryStore.setState({ multiSelectedPaths: ['/nas/a.ARW'] });
    actions.handleRate(3);
    useLibraryStore.setState({ multiSelectedPaths: ['/nas/b.ARW'] });
    await answerAll();
    expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths: ['/nas/a.ARW'], rating: 3 }]);
  });

  it('never remove a keyword on undo that the photo already had', async () => {
    disk = { '/nas/a.ARW': { keywords: [['Kyoto']] }, '/nas/b.ARW': {} };
    open('/nas', Object.keys(disk));
    const edit = editKeywords(Object.keys(disk), { add: [['Kyoto']] });
    await answerAll();
    await edit;
    expect(calls(Invokes.AddKeywordsForPaths).map(({ paths }) => paths)).toEqual([['/nas/b.ARW']]);
    await undoLibraryChange();
    expect(calls(Invokes.RemoveKeywordsForPaths).map(({ paths }) => paths)).toEqual([['/nas/b.ARW']]);
  });

  it.each([
    ['painting', () => (setPainter(['Kyoto']), paintKeyword('/nas/a.ARW'))],
    ['the shortcut', () => void toggleKeyword(['Kyoto'], ['/nas/a.ARW'])],
  ])('%s takes away a keyword the photo has, and undo puts it back', async (_, act) => {
    disk = { '/nas/a.ARW': { keywords: [['Kyoto']] } };
    open('/nas', Object.keys(disk));
    act();
    await flush();
    await answerAll();
    setPainter(null);
    expect(shown('/nas/a.ARW').keywords).toEqual([]);
    await undoLibraryChange();
    expect(shown('/nas/a.ARW').keywords).toEqual([['Kyoto']]);
  });

  it('dropped on a keyword: undo leaves it on the photos that had it', async () => {
    disk = { '/nas/a.ARW': { keywords: [['Kyoto']] }, '/nas/b.ARW': {} };
    open('/nas', Object.keys(disk));
    const drop = assignKeyword(Object.keys(disk), ['Kyoto']);
    await answerAll();
    await drop;
    await undoLibraryChange();
    expect(calls(Invokes.RemoveKeywordsForPaths).map(({ paths }) => paths)).toEqual([['/nas/b.ARW']]);
  });

  const pendingAgain = (path: string) =>
    useLibraryStore.setState(({ imageList }) => ({
      imageList: imageList.map((entry) => (entry.path === path ? { ...entry, is_pending: true } : entry)),
    }));

  it('are what undo takes back, not an older change', async () => {
    disk = { '/nas/a.ARW': { rating: 1 }, '/nas/b.ARW': { rating: 2 } };
    const actions = await hook(() => useLibraryActions());
    open('/nas', Object.keys(disk));
    await answerAll();
    actions.handleRate(5, ['/nas/a.ARW']);
    await flush();
    pendingAgain('/nas/b.ARW');
    actions.handleRate(3, ['/nas/b.ARW']);
    await undoLibraryChange();
    await answerAll();
    expect([shown('/nas/a.ARW').rating, shown('/nas/b.ARW').rating]).toEqual([5, 2]);
    await undoLibraryChange();
    expect(shown('/nas/a.ARW').rating).toBe(1);
    expect(calls(Invokes.SetRatingForPaths).some(({ paths }) => (paths as string[]).includes('/nas/b.ARW'))).toBe(
      false,
    );
    expect(toast.warning).not.toHaveBeenCalled();
  });

  it('are never written when undo came first', async () => {
    disk['/nas/a.ARW'] = { rating: 4 };
    const actions = await hook(() => useLibraryActions());
    open('/nas', ['/nas/a.ARW']);
    expect(canUndoLibraryChange()).toBe(false);
    actions.handleRate(3, ['/nas/a.ARW']);
    void editKeywords(['/nas/a.ARW'], { add: [['Kyoto']] });
    for (let i = 0; i < 2; i++) {
      expect(canUndoLibraryChange()).toBe(true);
      await undoLibraryChange();
    }
    expect(canUndoLibraryChange()).toBe(false);
    await answerAll();
    expect(shown('/nas/a.ARW').rating).toBe(4);
    expect([Invokes.SetRatingForPaths, Invokes.AddKeywordsForPaths].flatMap(calls)).toEqual([]);
    expect(toast.warning).not.toHaveBeenCalled();
  });

  it('do not make undo touch another folder when theirs was left', async () => {
    disk = { '/nas/a.ARW': { rating: 1 }, '/nas/b.ARW': { rating: 2 } };
    const actions = await hook(() => useLibraryActions());
    open('/nas', Object.keys(disk));
    await answerAll();
    actions.handleRate(5, ['/nas/a.ARW']);
    await flush();
    pendingAgain('/nas/b.ARW');
    actions.handleRate(3, ['/nas/b.ARW']);
    const undo = undoLibraryChange();
    useLibraryStore.setState({ currentFolderPath: '/other', imageList: [] });
    await undo;
    await answerAll();
    expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths: ['/nas/a.ARW'], rating: 5 }]);
  });

  it('are undone from the newest to the oldest while some still wait', async () => {
    disk = { '/nas/a.ARW': { rating: 1 }, '/nas/b.ARW': { rating: 2 } };
    const actions = await hook(() => useLibraryActions());
    open('/nas', Object.keys(disk));
    await answerAll();
    Object.keys(disk).forEach(pendingAgain);
    actions.handleRate(5, ['/nas/a.ARW']);
    actions.handleRate(3, ['/nas/b.ARW']);
    await new Promise((resolve) => setTimeout(resolve, 5));
    await answerNext();
    expect(shown('/nas/a.ARW').rating).toBe(5);
    expect(shown('/nas/b.ARW').is_pending).toBe(true);
    await undoLibraryChange();
    await answerAll();
    expect([shown('/nas/a.ARW').rating, shown('/nas/b.ARW').rating]).toEqual([5, 2]);
    await undoLibraryChange();
    expect(shown('/nas/a.ARW').rating).toBe(1);
  });

  it('do not hold back the next folder when the share hangs', async () => {
    const actions = await hook(() => useLibraryActions());
    open('/nas', ['/nas/a.ARW']);
    actions.handleRate(3, ['/nas/a.ARW']);
    await flush();
    // The answer for /nas/a.ARW never comes.
    useLibraryStore.setState({ currentFolderPath: '/local', imageList: [image('/local/b.ARW')], imageRatings: {} });
    await flush();
    actions.handleRate(4, ['/local/b.ARW']);
    await flush();
    expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths: ['/local/b.ARW'], rating: 4 }]);
  });

  it('are refused when the photo cannot be read or its folder was left', async () => {
    const actions = await hook(() => useLibraryActions());
    open('/nas', ['/nas/gone.ARW']);
    actions.handleRate(3, ['/nas/gone.ARW']);
    await flush();
    await answerAll();
    expect(shown('/nas/gone.ARW').is_pending).toBe(true);
    expect(toast.warning).toHaveBeenCalledTimes(1);

    disk['/other/b.ARW'] = { rating: 4 };
    open('/other', ['/other/b.ARW']);
    actions.handleRate(3, ['/other/b.ARW']);
    await flush();
    useLibraryStore.setState({ currentFolderPath: '/third', imageList: [] });
    await answerAll();
    await flush();
    expect(toast.warning).toHaveBeenCalledTimes(2);
    expect(calls(Invokes.SetRatingForPaths)).toEqual([]);
  });

  it('do not delete rejected photos from an incomplete list', async () => {
    disk = { '/nas/a.ARW': { flag: ImageFlag.Reject }, '/nas/b.ARW': {} };
    mockCommand('is_on_network_share', () => false);
    const { handleDeleteRejected } = await hook(() => useFileOperations(vi.fn(), vi.fn(), vi.fn(), vi.fn(), []));
    open('/nas', Object.keys(disk));
    await handleDeleteRejected();
    expect(useUIStore.getState().confirmModalState.isOpen).toBe(false);
    expect(toast.warning).toHaveBeenCalledTimes(1);
    await answerAll();
    expect(guardPendingValues()).toBe(true);
    await handleDeleteRejected();
    expect(useUIStore.getState().confirmModalState.isOpen).toBe(true);
  });

  // #1193: the edits of one photo can't be read.
  it('leave out the photo that can not be read, name it, and go on with the others', async () => {
    const actions = await hook(() => useLibraryActions());
    disk = { '/nas/a.ARW': { rating: 2 }, '/nas/c.ARW': {} };
    const all = ['/nas/a.ARW', '/nas/bad.ARW', '/nas/c.ARW'];
    const good = ['/nas/a.ARW', '/nas/c.ARW'];
    open('/nas', all);
    await answerAll();
    const named = () => vi.mocked(toast.warning).mock.calls.map(([text]) => String(text));
    const run = async (act: () => unknown) => {
      vi.mocked(toast.warning).mockClear();
      void act();
      await flush();
      await answerAll();
      await flush();
      expect(named()).toHaveLength(1);
    };
    await run(() => actions.handleRate(3, all));
    await run(() => actions.handleSetFlag(ImageFlag.Pick, all));
    await run(() => actions.handleSetColorLabel('red', all));
    await run(() => editKeywords(all, { add: [['Sea']] }));
    await run(() => assignKeyword(all, ['Kyoto']));
    await run(() =>
      setPhotoFlags(
        all.map((path) => ({ path, flag: null })),
        'Keep',
      ),
    );
    for (const command of [
      Invokes.SetRatingForPaths,
      Invokes.SetFlagForPaths,
      Invokes.SetColorLabelForPaths,
      Invokes.AddKeywordsForPaths,
    ]) {
      expect(calls(command).length).toBeGreaterThan(0);
      calls(command).forEach(({ paths }) => expect(paths).toEqual(good));
    }
    expect(shown('/nas/bad.ARW')).toMatchObject({ is_pending: true, rating: 0, flag: null, keywords: [] });
    expect(shown('/nas/a.ARW').rating).toBe(3);

    // The next press reads it again.
    disk['/nas/bad.ARW'] = { rating: 5 };
    vi.mocked(toast.warning).mockClear();
    actions.handleRate(4, all);
    await flush();
    await answerAll();
    await flush();
    expect(calls(Invokes.SetRatingForPaths).at(-1)).toMatchObject({ paths: all, rating: 4 });
    expect(named()).toEqual([]);
  });

  it('do not wait for it when stars go to the whole stack', async () => {
    const actions = await hook(() => useLibraryActions());
    disk = { '/nas/a.ARW': {} };
    open('/nas', ['/nas/a.ARW', '/nas/bad.ARW']);
    useLibraryStore.setState({ applyMetadataToStack: true });
    await answerAll();
    actions.handleRate(3, ['/nas/a.ARW']);
    await flush();
    await answerAll();
    await flush();
    expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths: ['/nas/a.ARW'], rating: 3 }]);
  });

  it('on the whole folder go on without it once the reading has ended', async () => {
    disk = { '/nas/a.ARW': { flag: ImageFlag.Reject } };
    open('/nas', ['/nas/a.ARW', '/nas/bad.ARW']);
    expect(guardPendingValues()).toBe(false);
    await answerAll();
    vi.mocked(toast.warning).mockClear();
    expect(guardPendingValues()).toBe(true);
    expect(toast.warning).toHaveBeenCalledTimes(1);
    await answerAll();
    // Nothing of a folder that does not answer at all.
    open('/gone', ['/gone/a.ARW', '/gone/b.ARW']);
    await answerAll();
    expect(guardPendingValues()).toBe(false);
  });

  // The grid keeps the flag that a photo had the last time it was read.
  it('do not delete a photo that was rejected the last time but can not be read now', async () => {
    mockCommand('is_on_network_share', () => false);
    const deleted = async () => {
      const { handleDeleteRejected } = await hook(() => useFileOperations(vi.fn(), vi.fn(), vi.fn(), vi.fn(), []));
      useUIStore.setState(initialUI, true);
      await handleDeleteRejected();
      const { isOpen, message } = useUIStore.getState().confirmModalState;
      return isOpen ? message : null;
    };
    const rejected = (path: string, is_pending?: boolean) => image(path, { flag: ImageFlag.Reject, is_pending });
    const list = (...imageList: ImageFile[]) => useLibraryStore.setState({ currentFolderPath: '/nas', imageList });
    list(image('/nas/ok.ARW'), rejected('/nas/bad.ARW', true));
    await answerAll();
    expect(await deleted()).toBeNull();
    await answerAll();
    // Deleting the original would take the unread edits of its virtual copy along.
    list(rejected('/nas/a.ARW'), image('/nas/a.ARW?vc=abc123', { is_pending: true }));
    await answerAll();
    expect(await deleted()).toBeNull();
    await answerAll();
    list(rejected('/nas/a.ARW'), rejected('/nas/bad.ARW', true));
    await answerAll();
    expect(await deleted()).not.toBeNull();
  });

  // Its stars and edits are not known, so nothing would protect it.
  it.each([
    [CullingModal, 'modals.culling.startCulling', Invokes.CullImages],
    [DuplicatesModal, 'modals.duplicates.start', Invokes.FindDuplicateFiles],
  ])('do not cull or compare a photo that can not be read (%#)', async (Dialog, start, command) => {
    const culled = { similarGroups: [], blurryImages: [], closedEyes: [], failedPaths: [] };
    mockCommand(command, () => ({ ...culled, scanned: 1, failed: [], groups: [] }));
    const imagePaths = ['/nas/ok.ARW', '/nas/bad.ARW'];
    useLibraryStore.setState({
      currentFolderPath: '/nas',
      imageList: [image('/nas/ok.ARW'), image('/nas/bad.ARW', { is_pending: true })],
    });
    const container = document.body.appendChild(document.createElement('div'));
    const root = createRoot(container);
    const props = { isOpen: true, onClose: vi.fn(), onMarkRejected: vi.fn(), imagePaths };
    await act(async () => root.render(createElement(Dialog, props)));
    const button = [...document.querySelectorAll('button')].find((entry) => entry.textContent?.includes(start));
    const named = vi.spyOn(i18n, 't');
    // One press: it waits for the values, and says which photo is left out.
    await act(async () => button!.click());
    await answerAll();
    await act(async () => flush());
    expect(calls(command)).toEqual([expect.objectContaining({ paths: ['/nas/ok.ARW'] })]);
    expect(toast.warning).toHaveBeenCalledTimes(1);
    expect(named).toHaveBeenCalledWith('library.pendingValues.leftOut', { names: 'bad.ARW' });
    await act(async () => root.unmount());
    container.remove();
  });

  it('do not hold back the location of the other photos', async () => {
    mockCommand(Invokes.SetLocationForPaths, () => ({}));
    useLibraryStore.setState({
      currentFolderPath: '/nas',
      imageList: [image('/nas/ok.ARW'), image('/nas/bad.ARW', { is_pending: true })],
    });
    const saved = setLocation({ lat: 35, lon: 135 }, ['/nas/ok.ARW', '/nas/bad.ARW']);
    await flush();
    await answerAll();
    await saved;
    expect(calls(Invokes.SetLocationForPaths)).toEqual([expect.objectContaining({ paths: ['/nas/ok.ARW'] })]);
    expect(toast.warning).toHaveBeenCalledTimes(1);
  });
});
