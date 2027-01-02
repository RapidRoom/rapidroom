// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import { wasTakenAway } from '../../utils/filterExitUndo';
import { moveFiles } from '../../utils/libraryOps';
import { renamePhotos } from '../../utils/rapidroom/renameSteps';
import { useFileOperations } from '../useFileOperations';

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const A = '/p/1.ARW';
const B = '/p/2.ARW';
const options = { groupMode: 'auto', groupSeconds: 1 } as const;
let root: Root;
let files: ReturnType<typeof useFileOperations>;
/** Which photo is under each name. */
let disk: Map<string, string>;
let trash: string[];
const after = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const wait = (ms: number) => act(async () => void (await after(ms)));
const list = () =>
  useLibraryStore.setState({ imageList: [...disk.keys()].map((path) => ({ path, rating: 0 }) as ImageFile) });
/** Takes longer than the rename, as in a big folder. */
const refresh = async () => {
  await after(200);
  list();
};
/** The one that the delete waits for. */
let refreshAfterDelete = refresh;
const Page = () => {
  files = useFileOperations(
    () => refreshAfterDelete(),
    async () => {},
    () => {},
    () => {},
    [],
  );
  return null;
};
/** The backend does one action at a time in a folder. */
let turn: Promise<unknown> = Promise.resolve();
const inTurn = <T,>(ms: number, work: () => T) => {
  const mine = turn.then(() => after(ms)).then(work);
  turn = mine.catch(() => {});
  return mine;
};
const take = (path: string) => {
  const photo = disk.get(path);
  disk.delete(path);
  return photo;
};

beforeEach(async () => {
  resetTauriMock();
  disk = new Map([
    [A, 'photo 1'],
    [B, 'photo 2'],
  ]);
  trash = [];
  refreshAfterDelete = refresh;
  mockCommand('photo_stamps', () => ({}));
  mockCommand('delete_files_from_disk', (args) =>
    inTurn(100, () => {
      trash.push(...(args!.paths as string[]).flatMap((path) => take(path) ?? []));
      return { trashed: 1, notTrashed: [], unfinishedRequests: [], trashError: null, network: false };
    }),
  );
  mockCommand(Invokes.RenameFiles, (args) =>
    inTurn(10, () => {
      const [from] = args!.paths as string[];
      const to = args!.nameTemplate as string;
      disk.set(to, take(from)!);
      return { files: [{ from, to }], images: [{ from, to }] };
    }),
  );
  mockCommand(Invokes.MoveFiles, (args) =>
    inTurn(10, () => {
      const moved = (args!.sourcePaths as string[]).filter((path) => disk.has(path));
      moved.forEach((path) => disk.set(path.replace('/p/', '/q/'), take(path)!));
      return { moved: Object.fromEntries(moved.map((path) => [path, path.replace('/p/', '/q/')])), error: null };
    }),
  );
  list();
  useUIStore.setState({ libraryRefreshHandler: refresh });
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Page)));
});
afterEach(() => act(async () => root.unmount()));

it.each(['deleted', 'moved', 'renamed'])(
  'a photo that is deleted and then %s while it still shows: not the one that got its name meanwhile',
  async (action) => {
    await act(async () => void files.executeDelete([A]));
    await wait(20);
    await act(async () => void renamePhotos([B], A, options));
    await wait(20);
    await act(async () => {
      if (action === 'deleted') void files.executeDelete([A]);
      else if (action === 'moved') void moveFiles([A], '/q');
      else void renamePhotos([A], '/p/3.ARW', options);
    });
    await wait(1500);
    expect(trash).toEqual(['photo 1']);
    expect([...disk]).toEqual([[A, 'photo 2']]);
  },
);

it('a delete that ends late leaves the photo open that has the name by now, and it does not count as deleted', async () => {
  refreshAfterDelete = () => after(600).then(list);
  await act(async () => void files.executeDelete([A]));
  await wait(20);
  await act(async () => void renamePhotos([B], A, options));
  await wait(450);
  const open = { path: A, isReady: true } as SelectedImage;
  useEditorStore.setState({ selectedImage: open });
  await wait(600);
  expect(useEditorStore.getState().selectedImage).toEqual(open);
  expect(await wasTakenAway(A)).toBe(false);
});
