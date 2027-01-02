import { beforeEach, expect, it } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { listWork } from '../../test/listWork';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { removePathsFromAlbum, resetAlbumSyncState } from '../albums';
import { markExtrasRejected } from '../duplicateMarking';
import { coversPhotos, isAtOrIn, placesOf } from '../editorAutosave';
import { restoreLibraryMetadata, type StepSnapshot } from '../filterExitUndo';
import { sendBack, setPhotoFlags } from '../libraryOps';
import { commandLine, holdPhotoWrites, queuePhotosWrite } from '../photoWriteQueue';
import { moveWithEdits } from './moveWithEdits';
import { chosenSince, namesSince, runWhenRead } from './pendingValues';

// Every action below goes through its photos a few times, and not through the whole list for each of them.
const COUNT = 2000;
const LINEAR = COUNT * 150;
const photos = (folder: string) => Array.from({ length: COUNT }, (_, i) => `/photos/${folder}/DSC${i}.ARW`);
const paths = photos('day 1');
const others = photos('day 2');

beforeEach(() => {
  resetTauriMock();
  const imageList = paths.map((path) => ({ path, flag: null }) as ImageFile);
  useLibraryStore.setState({ imageList, imageRatings: {}, albumTree: [] });
});

it('undo of stars', async () => {
  const sent: unknown[] = [];
  mockCommand(Invokes.SetRatingForPaths, (args) => void sent.push(args));
  const step: StepSnapshot = new Map(
    paths.map((path, i) => [path, { rating: i % 2, flag: null, color: null, changed: ['rating'] }]),
  );
  expect(await listWork(() => restoreLibraryMetadata(step))).toBeLessThan(LINEAR);
  expect(sent).toEqual([0, 1].map((rating) => ({ rating, paths: paths.filter((_, i) => i % 2 === rating) })));
});

it('undo of rejected duplicates', async () => {
  const images = paths.map((path, i) => ({ path, flag: i % 2 ? ImageFlag.Pick : null }) as ImageFile);
  const given: unknown[] = [];
  const undo = markExtrasRejected(images, paths, (flag, files) => given.push([flag, files]));
  expect(await listWork(undo)).toBeLessThan(LINEAR);
  expect(given.slice(1)).toEqual([
    [null, paths.filter((_, i) => i % 2 === 0)],
    [ImageFlag.Pick, paths.filter((_, i) => i % 2 === 1)],
  ]);
});

it('flags from the duplicates and culling results', async () => {
  const sent: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void sent.push(args));
  const wanted = paths.map((path, i) => ({ path, flag: i % 2 ? ImageFlag.Pick : ImageFlag.Reject }));
  expect(await listWork(() => setPhotoFlags(wanted, 'flags'))).toBeLessThan(LINEAR);
  expect(sent).toEqual([
    { flag: ImageFlag.Reject, paths: paths.filter((_, i) => i % 2 === 0) },
    { flag: ImageFlag.Pick, paths: paths.filter((_, i) => i % 2 === 1) },
  ]);
});

it('undo of a move', async () => {
  const sent: unknown[] = [];
  const back = Object.fromEntries(others.map((path, i) => [path, paths[i]]));
  mockCommand(Invokes.MoveFiles, (args) => {
    sent.push(args);
    return { moved: back, error: null };
  });
  let done = new Set<string>();
  const undo = async () => {
    done = await sendBack(
      paths.map((path, i) => [path, others[i]]),
      {},
    );
  };
  expect(await listWork(undo)).toBeLessThan(LINEAR);
  expect(sent).toEqual([{ sourcePaths: others, destinationFolder: '/photos/day 1' }]);
  expect([...done]).toEqual(others);
});

it('photos taken out of an album', async () => {
  resetAlbumSyncState();
  const album = { type: 'album', id: 'a', name: 'a', images: paths };
  const kept = [...paths.slice(0, 10), paths.at(-1)!];
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [album], revision: 1 }));
  mockCommand(Invokes.SaveAlbums, (args) => ({ tree: args?.tree, revision: 2 }));
  expect(await listWork(() => removePathsFromAlbum('a', paths.slice(10, -1)))).toBeLessThan(LINEAR);
  expect(useLibraryStore.getState().albumTree).toEqual([{ ...album, images: kept }]);
  expect(useLibraryStore.getState().imageList.map(({ path }) => path)).toEqual(kept);
});

it('a move, and what was given to its photos meanwhile', async () => {
  const now = namesSince();
  const work = await listWork(async () => {
    await moveWithEdits(
      paths,
      async () => {},
      () => Object.fromEntries(paths.map((path, i) => [path, others[i]])),
    );
    expect(paths.map(now)).toEqual(others);
    expect(paths.map((path) => now(`${path}?vc=1`))).toEqual(others.map((path) => `${path}?vc=1`));
  });
  expect(work).toBeLessThan(LINEAR);
});

it('a choice of photos that is older than a move of others', async () => {
  const chosen = chosenSince();
  await moveWithEdits(
    others,
    async () => {},
    () => Object.fromEntries(others.map((path) => [path, path.replace('day 2', 'day 3')])),
  );
  expect(
    await listWork(() => {
      expect(chosen(paths)).toEqual(paths);
    }),
  ).toBeLessThan(LINEAR);
  expect(() => chosen(['/photos/day 3/DSC7.ARW'])).toThrow();
});

it('a large write while another one waits for a move', async () => {
  const order: string[] = [];
  const { release } = holdPhotoWrites((path) => path === paths[0], [paths[0]]);
  const waiting = queuePhotosWrite(paths, async () => order.push('waited'));
  let other: Promise<unknown> = Promise.resolve();
  expect(await listWork(() => (other = queuePhotosWrite(others, async () => order.push('other'))))).toBeLessThan(
    LINEAR,
  );
  await other;
  const later = queuePhotosWrite([paths[9]], async () => order.push('later'));
  release((path) => path);
  await Promise.all([waiting, later]);
  expect(order).toEqual(['other', 'waited', 'later']);
});

it('a large command after another one that waits for a move', async () => {
  const inLine = commandLine();
  const { release } = holdPhotoWrites((path) => path === paths[0], [paths[0]]);
  const order: string[] = [];
  const first = inLine(paths, async () => order.push('first'));
  let second: Promise<unknown> = Promise.resolve();
  expect(await listWork(() => void (second = inLine(others, async () => order.push('second'))))).toBeLessThan(LINEAR);
  await second;
  release((path) => path);
  await first;
  expect(order).toEqual(['second', 'first']);
});

it('stars for many photos while those of others wait for their values', async () => {
  const imageList = [...paths, ...others].map((path) => ({ path, flag: null, is_pending: true }) as ImageFile);
  let answer = (_: ImageFile[]) => {};
  mockCommand(Invokes.ReadPendingValues, () => new Promise((resolve) => (answer = resolve)));
  useLibraryStore.setState({ imageList });
  runWhenRead(paths, () => {});
  expect(await listWork(() => void runWhenRead(others, () => {}))).toBeLessThan(LINEAR);
  useLibraryStore.setState({ imageList: [] });
  answer([]);
});

it('the photos that a move covers', async () => {
  const covers = coversPhotos(paths);
  expect(await listWork(() => expect(others.some(covers)).toBe(false))).toBeLessThan(LINEAR);

  const places = [
    '',
    '/',
    '/a',
    '/a/',
    '/a/b',
    '/a/b.ARW',
    '/a/b.ARW?vc=1',
    '/a/b.ARW?vc=12',
    '/a/bc',
    'C:\\a',
    'C:\\a\\b',
  ];
  for (const path of places)
    expect(placesOf(path).filter((place) => places.includes(place))).toEqual(
      places.filter((place) => isAtOrIn(path, place)),
    );
});
