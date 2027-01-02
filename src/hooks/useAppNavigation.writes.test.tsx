// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../store/useLibraryStore';
import { flagMedia, labelMedia, rateMedia, usePoolMetadata } from '../components/video/mediaPool/poolMetadata';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { ImageFlag, type ImageFile } from '../types/library';
import { LibraryViewMode, type AppSettings } from '../types/settings';
import type { MediaRef } from '../types/video';
import { setPhotoFlags } from '../utils/libraryOps';
import { forgetLibraryChanges, undoLibraryChange } from '../utils/libraryUndo';
import { useAppNavigation } from './useAppNavigation';
import { useLibraryActions } from './useLibraryActions';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: vi.fn(() => false), dismiss: vi.fn(), error: vi.fn(), update: vi.fn() }),
}));

const PATH = '/photos/a.ARW';
const OLD = { rating: 2, flag: ImageFlag.Reject, label: 'red', tags: ['tree', 'color:red'] };
const NEW = { rating: 5, flag: ImageFlag.Pick, label: 'blue', tags: ['tree', 'color:blue'] };

const initialLibrary = useLibraryStore.getState();
const initialSettings = useSettingsStore.getState();
const initialUI = useUIStore.getState();
let root: Root;
let navigation: ReturnType<typeof useAppNavigation>;
let actions: ReturnType<typeof useLibraryActions>;
/** What the backend still has to answer, oldest first. */
let open: Array<{ command: string; answer: (value?: unknown) => void; fail: () => void }>;

const photo = (values: Partial<ImageFile>) =>
  ({ path: PATH, is_raw: true, modified: 1, group_id: null, ...values }) as ImageFile;
const settle = () => act(async () => void (await new Promise((resolve) => setTimeout(resolve, 0))));
const take = async (command: string) => {
  await settle();
  const index = open.findIndex((entry) => entry.command === command);
  expect(index, `${command} was not asked`).toBeGreaterThanOrEqual(0);
  return open.splice(index, 1)[0];
};
const answer = async (command: string, value?: unknown) => {
  (await take(command)).answer(value);
  await settle();
};
const answerAll = async () => {
  await settle();
  while (open.length > 0) await answer(open[0].command);
};
const shown = () => {
  const { imageList, imageRatings } = useLibraryStore.getState();
  const { flag, label, tags } = imageList.find(({ path }) => path === PATH)!;
  return { rating: imageRatings[PATH] ?? 0, flag, label, tags };
};
const change = async () => {
  actions.handleRate(5, [PATH]);
  actions.handleSetFlag(ImageFlag.Pick, [PATH]);
  actions.handleSetColorLabel('blue', [PATH]);
  await settle();
  expect(shown()).toEqual(NEW);
};
const WRITES = [Invokes.SetRatingForPaths, Invokes.SetFlagForPaths, Invokes.SetColorLabelForPaths];

beforeEach(async () => {
  resetTauriMock();
  forgetLibraryChanges();
  open = [];
  for (const command of [Invokes.ListImagesInDir, Invokes.GetAlbumImages, Invokes.ReadPendingValues, ...WRITES])
    mockCommand(
      command,
      () =>
        new Promise((resolve, reject) =>
          open.push({ command, answer: resolve, fail: () => reject(new Error('disk full')) }),
        ),
    );
  mockCommand('cancel_thumbnail_generation', () => undefined);
  mockCommand('start_background_indexing', () => undefined);
  mockCommand(Invokes.ReadExifForPaths, () => ({}));
  useSettingsStore.setState({ appSettings: { libraryViewMode: LibraryViewMode.Flat } as AppSettings });
  useUIStore.setState({ activeView: 'library' });
  useLibraryStore.setState({
    currentFolderPath: '/photos',
    rootPaths: ['/photos'],
    imageList: [photo(OLD)],
    imageRatings: { [PATH]: OLD.rating },
  });
  const refs = {
    transformWrapperRef: { current: null },
    preloadedDataRef: { current: null },
    cachedEditStateRef: { current: null },
    selectedImagePathRef: { current: null },
    isBackendReadyRef: { current: false },
    latestRenderedJobIdRef: { current: 0 },
    previewJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
    prevAdjustmentsRef: { current: null },
  };
  function Harness() {
    navigation = useAppNavigation({ clearThumbnailQueue: () => {}, refs });
    actions = useLibraryActions();
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});

afterEach(async () => {
  await answerAll();
  await act(async () => root.unmount());
  useLibraryStore.setState(initialLibrary, true);
  useSettingsStore.setState(initialSettings, true);
  useUIStore.setState(initialUI, true);
});

const LISTINGS = [
  [
    'a folder',
    Invokes.ListImagesInDir,
    () => navigation.handleSelectSubfolder('/photos', false, undefined, false, true),
  ],
  ['an album', Invokes.GetAlbumImages, () => navigation.handleSelectAlbum('album', 'Trip', [PATH], true)],
] as const;

it.each(LISTINGS)(
  '%s read again during a write keeps the new values, and undo writes the old ones',
  async (...args) => {
    const [, command, reload] = args;
    await change();
    void reload();
    await answer(command, [photo(OLD)]);
    expect(shown()).toEqual(NEW);
    for (const write of WRITES) await answer(write);
    expect(shown()).toEqual(NEW);

    for (const _ of WRITES) {
      const undone = undoLibraryChange();
      await answerAll();
      await undone;
    }
    expect(shown()).toEqual(OLD);
  },
);

it.each(LISTINGS)('%s keeps values whose write ended while it was read', async (...args) => {
  const [, command, reload] = args;
  await change();
  void reload();
  for (const write of WRITES) await answer(write);
  await answer(command, [photo(OLD)]);
  expect(shown()).toEqual(NEW);

  // Read after the writes: the disk is right, also when another program changed it.
  void reload();
  await answer(command, [photo({ ...NEW, rating: 1 })]);
  expect(shown()).toEqual({ ...NEW, rating: 1 });
});

it('a folder sorted by capture date keeps changes made while the dates are read', async () => {
  useLibraryStore.setState({ sortCriteria: { key: 'date_taken', order: 'asc' } });
  mockCommand('read_sort_values', () => ({}));
  let dates!: (value: unknown) => void;
  mockCommand(Invokes.ReadExifForPaths, () => new Promise((resolve) => (dates = resolve)));
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  await answer(Invokes.ListImagesInDir, [photo(OLD)]);
  await change();
  for (const write of WRITES) await answer(write);
  dates({});
  await settle();
  expect(shown()).toEqual(NEW);
});

it('a folder sorted by capture date drops a change whose write failed while the dates were read', async () => {
  useLibraryStore.setState({ sortCriteria: { key: 'date_taken', order: 'asc' } });
  mockCommand('read_sort_values', () => ({}));
  let dates!: (value: unknown) => void;
  mockCommand(Invokes.ReadExifForPaths, () => new Promise((resolve) => (dates = resolve)));
  await change();
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  await answer(Invokes.ListImagesInDir, [photo(OLD)]);
  for (const write of WRITES) {
    (await take(write)).fail();
    await settle();
  }
  dates({});
  await settle();
  expect(shown()).toEqual(OLD);
});

it.each(['during', 'after'])('a folder read again %s a write of the media pool keeps its values', async (when) => {
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  const listing = await take(Invokes.ListImagesInDir);
  rateMedia([PATH], 5);
  flagMedia([PATH], ImageFlag.Pick);
  labelMedia([PATH], 'blue');
  if (when === 'after') for (const write of WRITES) await answer(write);
  listing.answer([photo(OLD)]);
  await settle();
  expect(shown()).toEqual(NEW);
});

it('a write of the media pool that failed is taken back', async () => {
  rateMedia([PATH], 5);
  expect(shown()).toMatchObject({ rating: 5, flag: null });
  (await take(Invokes.SetRatingForPaths)).fail();
  await settle();
  expect(shown()).toEqual(OLD);
});

it('a refused write of a clip whose folder was not shown puts back what the pool knew', async () => {
  const path = '/clips/b.MP4';
  const media = [{ id: 'b', path, kind: 'video' }] as MediaRef[];
  let clips!: ReturnType<typeof usePoolMetadata>['files'];
  function Pool() {
    clips = usePoolMetadata(media, false).files;
    return null;
  }
  await act(async () => root.render(createElement(Pool)));
  await answer(Invokes.GetAlbumImages, [{ ...photo(OLD), path }]);

  rateMedia([path], 5);
  labelMedia([path], 'blue');
  (await take(Invokes.SetRatingForPaths)).fail();
  await settle();
  await answer(Invokes.SetColorLabelForPaths);
  expect(clips[path]).toMatchObject({ rating: 2, flag: ImageFlag.Reject, label: 'blue' });

  rateMedia([path], 5);
  flagMedia([path], ImageFlag.Pick);
  void navigation.handleSelectSubfolder('/clips', false, undefined, false, true);
  await answer(Invokes.ListImagesInDir, [{ ...photo(OLD), path }]);
  for (const write of WRITES.slice(0, 2)) {
    (await take(write)).fail();
    await settle();
  }
  const { imageList, imageRatings } = useLibraryStore.getState();
  expect(imageRatings[path]).toBe(2);
  expect(imageList[0].flag).toBe(ImageFlag.Reject);
  expect(clips[path]).toMatchObject({ rating: 2, flag: ImageFlag.Reject });
});

it('a clip rated while the media pool still reads its values keeps the new rating', async () => {
  const path = '/clips/c.MP4';
  const media = [{ id: 'c', path, kind: 'video' }] as MediaRef[];
  let clips!: ReturnType<typeof usePoolMetadata>['files'];
  function Pool() {
    clips = usePoolMetadata(media, false).files;
    return null;
  }
  await act(async () => root.render(createElement(Pool)));
  const reading = await take(Invokes.GetAlbumImages);
  rateMedia([path], 5);
  // What the undo step takes back.
  await answer(Invokes.ReadPendingValues, [{ ...photo(OLD), path }]);
  await answer(Invokes.SetRatingForPaths);
  reading.answer([{ ...photo(OLD), path }]);
  await settle();
  expect(clips[path].rating).toBe(5);
});

it('a label set in the media pool replaces the old one in the grid', async () => {
  labelMedia([PATH], 'blue');
  await answer(Invokes.SetColorLabelForPaths);
  expect(shown()).toMatchObject({ label: 'blue', tags: ['tree', 'color:blue'] });
});

it('values read later keep a write that was running', async () => {
  await change();
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  await answer(Invokes.ListImagesInDir, [photo({ is_pending: true })]);
  await answer(Invokes.ReadPendingValues, [photo(OLD)]);
  expect(shown()).toEqual(NEW);
});

it('a write that failed is not kept', async () => {
  actions.handleRate(5, [PATH]);
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  const listing = await take(Invokes.ListImagesInDir);
  (await take(Invokes.SetRatingForPaths)).fail();
  await settle();
  listing.answer([photo(OLD)]);
  await settle();
  expect(shown()).toEqual(OLD);
});

it('flags set outside the write queue are kept too, the newest one last', async () => {
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  const listing = await take(Invokes.ListImagesInDir);
  actions.handleSetFlag(null, [PATH]);
  await answer(Invokes.SetFlagForPaths);
  const flagged = setPhotoFlags([{ path: PATH, flag: ImageFlag.Pick }], 'Reject the others');
  await answer(Invokes.SetFlagForPaths);
  await flagged;
  listing.answer([photo(OLD)]);
  await settle();
  expect(shown().flag).toBe(ImageFlag.Pick);
});

it('a long reading keeps more than 100 writes', async () => {
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  const listing = await take(Invokes.ListImagesInDir);
  for (const path of [PATH, ...Array.from({ length: 100 }, (_, index) => `/photos/${index}.ARW`)]) {
    actions.handleRate(5, [path]);
    await answer(Invokes.SetRatingForPaths);
  }
  listing.answer([photo(OLD)]);
  await settle();
  expect(shown().rating).toBe(5);
});

it('undo of a rating keeps the reject of a photo whose values are not read yet', async () => {
  useLibraryStore.setState({ imageList: [photo({ ...OLD, rating: 3 })], imageRatings: { [PATH]: 3 } });
  actions.handleRate(0, [PATH]);
  await answer(Invokes.SetRatingForPaths);
  void navigation.handleSelectSubfolder('/photos', false, undefined, false, true);
  await answer(Invokes.ListImagesInDir, [photo({ is_pending: true })]);
  await take(Invokes.ReadPendingValues);
  const undone = undoLibraryChange();
  await answer(Invokes.SetRatingForPaths);
  await answer(Invokes.SetFlagForPaths);
  await undone;
  expect(shown()).toMatchObject({ rating: 3, flag: ImageFlag.Reject });
});
