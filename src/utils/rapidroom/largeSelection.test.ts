import { beforeEach, expect, it } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { listWork } from '../../test/listWork';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { removePathsFromAlbum, resetAlbumSyncState } from '../albums';
import { markExtrasRejected } from '../duplicateMarking';
import { restoreLibraryMetadata, type StepSnapshot } from '../filterExitUndo';
import { sendBack, setPhotoFlags } from '../libraryOps';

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
