// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { editKeywords, useLibraryActions } from '../../hooks/useLibraryActions';
import { useLibraryStore } from '../../store/useLibraryStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { getImmichAlbumImages } from '../immichApi';
import { forgetLibraryChanges, nextLibraryUndo, undoLibraryChange } from '../libraryUndo';
import { waitingActionsDone } from './pendingValues';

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
let album = 0;
/** What only the server knows. The list shows these photos without any values. */
let server: Record<string, Partial<ImageFile>>;
let paths: string[];

const calls = (command: string) =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([name]) => name === command)
    .map(([, args]) => args);

const actions = async () => {
  let value!: ReturnType<typeof useLibraryActions>;
  const Harness = () => {
    value = useLibraryActions();
    return null;
  };
  await act(async () => createRoot(document.createElement('div')).render(createElement(Harness)));
  return value;
};
const settle = () =>
  act(async () => {
    await waitingActionsDone();
    await new Promise((resolve) => setTimeout(resolve, 5));
  });
const undo = () => act(async () => void (await undoLibraryChange()));

beforeEach(async () => {
  resetTauriMock();
  vi.clearAllMocks();
  forgetLibraryChanges();
  useLibraryStore.setState(initialLibrary, true);
  album += 1;
  paths = [1, 2].map((n) => `/cache/${album}-${n}/IMG.ARW`);
  const unopened = { rating: 0, flag: null, label: null, keywords: [], is_cloud_placeholder: true };
  const images = paths.map((path) => ({ path, ...unopened }) as unknown as ImageFile);
  server = { [paths[0]]: { rating: 4, flag: ImageFlag.Pick, label: 'red', keywords: [['Sea']] }, [paths[1]]: {} };
  mockCommand('immich_get_images', () => images);
  mockCommand('immich_read_values', (args) =>
    (args as { paths: string[] }).paths
      .filter((path) => server[path])
      .map((path) => ({ ...images[0], path, ...server[path] })),
  );
  for (const command of [
    Invokes.SetRatingForPaths,
    Invokes.SetFlagForPaths,
    Invokes.SetColorLabelForPaths,
    Invokes.AddKeywordsForPaths,
    Invokes.RemoveKeywordsForPaths,
  ])
    mockCommand(command, () => undefined);
  useLibraryStore.setState({ imageList: await getImmichAlbumImages('immich:1'), multiSelectedPaths: paths });
});

// #1348: undo wrote 0 for a photo that nobody had opened, and the star was gone on the server.
it('undo gives an Immich photo back the star, flag and label that only the server had', async () => {
  const { handleRate, handleSetFlag, handleSetColorLabel } = await actions();
  handleRate(3);
  await settle();
  expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths, rating: 3 }]);
  await undo();
  expect(calls(Invokes.SetRatingForPaths).slice(1)).toEqual([
    { paths: [paths[0]], rating: 4 },
    { paths: [paths[1]], rating: 0 },
  ]);
  handleSetFlag(ImageFlag.Reject);
  handleSetColorLabel('blue');
  await settle();
  await undo();
  await undo();
  expect(calls(Invokes.SetFlagForPaths).slice(1)).toContainEqual({ paths: [paths[0]], flag: ImageFlag.Pick });
  expect(calls(Invokes.SetColorLabelForPaths).slice(1)).toContainEqual({ paths: [paths[0]], color: 'red' });
  expect(calls('immich_read_values')).toEqual([{ paths }]);
});

// #1414: the star of another computer was replaced by the one from before.
it('asks the server again once the album was loaded again', async () => {
  const { handleRate } = await actions();
  handleRate(3);
  await settle();
  server[paths[0]].rating = 5;
  useLibraryStore.setState({ imageList: await getImmichAlbumImages('immich:1') });
  handleRate(2);
  await settle();
  expect(calls('immich_read_values')).toEqual([{ paths }, { paths }]);
  await undo();
  expect(calls(Invokes.SetRatingForPaths)).toContainEqual({ paths: [paths[0]], rating: 5 });
});

it('undo of a keyword leaves it on the photo that had it on the server', async () => {
  void editKeywords(paths, { add: [['Sea']] });
  await settle();
  expect(calls(Invokes.AddKeywordsForPaths)).toMatchObject([{ paths: [paths[1]] }]);
  await undo();
  expect(calls(Invokes.RemoveKeywordsForPaths)).toMatchObject([{ paths: [paths[1]] }]);
});

it('a photo that the server does not answer for is left out and named, and asked for again', async () => {
  const { handleRate } = await actions();
  const answer = server[paths[0]];
  delete server[paths[0]];
  handleRate(3);
  await settle();
  expect(calls(Invokes.SetRatingForPaths)).toEqual([{ paths: [paths[1]], rating: 3 }]);
  expect(toast.warning).toHaveBeenCalledOnce();
  server[paths[0]] = answer;
  handleRate(2);
  await settle();
  expect(calls(Invokes.SetRatingForPaths).at(-1)).toEqual({ paths, rating: 2 });
});

it('nothing is written and there is no step when the server is gone', async () => {
  const { handleRate } = await actions();
  server = {};
  handleRate(3);
  await settle();
  expect(calls(Invokes.SetRatingForPaths)).toEqual([]);
  expect(nextLibraryUndo()).toBeNull();
});
