// @vitest-environment jsdom
import { createElement } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import { editKeywords, useLibraryActions } from '../../hooks/useLibraryActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { toggleKeyword } from '../../store/useOrganizeStore';
import { reviewPaths, reviewViewId, useReviewStore } from '../../store/useReviewStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { startRename } from '../../test/renames';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import type { SelectedImage } from '../../types/editor';
import { ImageFlag, type ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { DEFAULT_RENAME_OPTIONS, type RenameOutcome } from '../batchRename';
import { requestDateFolderMove, type DateFolderMovePreview } from '../dateFolderMoves';
import { restoreLibraryMetadata, type StepSnapshot } from '../filterExitUndo';
import { moveFiles, renameFolder, setPhotoFlags } from '../libraryOps';
import {
  nextLibraryRedo,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../libraryUndo';
import type { LeftPhoto } from './leftPhotos';
import { markGenerated, requestThumbnails } from '../thumbnails';
import { followPhotos, queuePhotoWrite } from '../photoWriteQueue';
import { moveWithEdits } from './moveWithEdits';
import { inValueOrder, namesNow, valuesRead } from './pendingValues';
import { setLocation } from './photoLocations';
import { renamePhotos, undoLastRename } from './renameSteps';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, options?: { count?: number; action?: string; names?: string }) =>
      [key, options?.count, options?.action, options?.names].filter((part) => part !== undefined).join(' '),
    language: 'en',
  },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warn: vi.fn(),
    warning: vi.fn(),
    dismiss: vi.fn(),
    isActive: () => false,
  }),
}));

const disk = new Map<string, string>();
const flags: Record<string, unknown> = {};
let lastRename: RenameOutcome | null = null;
/** The names that the next rename gives. */
let names: Record<string, string> = {};

const files = () => Object.fromEntries([...disk].sort());
const nameOf = (path: string) => path.slice(path.lastIndexOf('/') + 1);
const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/'));

const moveOnDisk = (changes: RenameOutcome['files']) => {
  const contents = changes.map(({ from }) => disk.get(from)!);
  changes.forEach(({ from }) => disk.delete(from));
  changes.forEach(({ to }, index) => disk.set(to, contents[index]));
  return { files: changes, images: changes };
};

// Behaves like rapidroom_rename_undo.rs.
const takeBack = ({ renamed, stamps }: { renamed: RenameOutcome; stamps: Record<string, string> }) => {
  let going = renamed.files.map(({ from, to }) => ({ from: to, to: from }));
  const reasons = new Map<string, LeftPhoto['reason']>();
  for (const { from } of going)
    if (!disk.has(from)) reasons.set(from, 'gone');
    else if (disk.get(from) !== stamps[from]) reasons.set(from, 'changed');
  for (let size = -1; size !== reasons.size;) {
    size = reasons.size;
    going = going.filter(({ from }) => !reasons.has(from));
    for (const { from, to } of going)
      if (disk.has(to) && !going.some((other) => other.from === to)) reasons.set(from, 'taken');
  }
  const outcome = moveOnDisk(going);
  const left = [...reasons].map(([path, reason]) => ({
    path,
    reason,
    isNameTaken: disk.has(renamed.files.find(({ to }) => to === path)!.from),
  }));
  return { outcome, left };
};

const dates: Record<string, string> = {};
const folders = new Set<string>();
const planByDate = (paths: string[]): DateFolderMovePreview => {
  const moves = paths.map((path) => ({
    photos: [path],
    destination: `/lib/${dates[nameOf(path)]}`,
    captureDate: dates[nameOf(path)],
    files: [path],
  }));
  const created = new Set(moves.map(({ destination }) => destination).filter((folder) => !folders.has(folder)));
  return { moves, skipped: [], foldersToCreate: [...created] };
};

const mockDisk = () => {
  mockCommand(Invokes.RenameFiles, (args) => {
    const changes = (args?.paths as string[]).map((from) => ({ from, to: `${folderOf(from)}/${names[nameOf(from)]}` }));
    return (lastRename = moveOnDisk(changes));
  });
  mockCommand(Invokes.UndoLastRename, () => {
    if (!lastRename) throw new Error('There is no rename to undo.');
    const changes = lastRename.files.map(({ from, to }) => ({ from: to, to: from }));
    lastRename = null;
    return moveOnDisk(changes);
  });
  mockCommand(Invokes.TakeBackRename, (args) => {
    const taken = takeBack(args as Parameters<typeof takeBack>[0]);
    if (taken.outcome.files.length > 0) lastRename = args?.undo ? null : taken.outcome;
    return taken;
  });
  mockCommand(Invokes.PhotoStamps, (args) =>
    Object.fromEntries(
      (args?.paths as string[]).filter((path) => disk.has(path)).map((path) => [path, disk.get(path)]),
    ),
  );
  mockCommand(Invokes.RenameFolder, ({ path, newName } = {}) => {
    const inside = [...disk.keys()].filter((file) => file.startsWith(`${path}/`));
    if (inside.length === 0) throw new Error('Path is not a directory.');
    const target = `${folderOf(`${path}`)}/${newName}`;
    moveOnDisk(inside.map((from) => ({ from, to: target + from.slice(`${path}`.length) })));
  });
  mockCommand('are_gone_from', ({ paths } = {}) =>
    (paths as string[]).every((path) => ![...disk.keys()].some((file) => file.startsWith(`${path}/`))),
  );
  mockCommand(Invokes.PreviewDateFolderMoves, (args) => planByDate(args?.paths as string[]));
  mockCommand(Invokes.MovePhotosToDateFolders, (args) => {
    const preview = args?.preview as DateFolderMovePreview;
    preview.foldersToCreate.forEach((folder) => folders.add(folder));
    const changes = preview.moves.map(({ photos: [from], destination }) => ({
      from,
      to: `${destination}/${nameOf(from)}`,
    }));
    moveOnDisk(changes);
    return { moved: Object.fromEntries(changes.map(({ from, to }) => [from, to])), error: null, merged: {} };
  });
  mockCommand(Invokes.MoveFiles, (args) => {
    const sources = args?.sourcePaths as string[];
    const changes = sources.map((from) => ({ from, to: `${args?.destinationFolder}/${nameOf(from)}` }));
    if (changes.some(({ to }) => disk.has(to))) return { moved: {}, error: 'File already exists' };
    moveOnDisk(changes);
    return { moved: Object.fromEntries(changes.map(({ from, to }) => [from, to])), error: null };
  });
  mockCommand(Invokes.RemoveEmptyFolders, (args) =>
    (args?.folders as string[]).filter(
      (folder) => ![...disk.keys()].some((file) => file.startsWith(`${folder}/`)) && folders.delete(folder),
    ),
  );
  mockCommand(Invokes.SetFlagForPaths, (args) => {
    for (const path of args?.paths as string[]) flags[disk.get(path) ?? `nothing at ${path}`] = args?.flag;
  });
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 0 }));
};

const list = () =>
  useLibraryStore.setState({
    imageList: [...disk.keys()].map((path) => ({ path, rating: 0, tags: [], flag: null }) as unknown as ImageFile),
  });

/** A step that notes on which photo, by its content, it was undone. */
const flagStep = (path: string) => {
  const side = (): StepSnapshot => new Map([[path, { rating: 0, flag: null, color: null, changed: ['flag'] }]]);
  recordLibraryChange({
    label: `flag ${path}`,
    undo: () => restoreLibraryMetadata(side()),
    redo: () => restoreLibraryMetadata(side()),
  });
};

const rename = (changes: Record<string, string>) => {
  names = changes;
  return renamePhotos(
    Object.keys(changes).map((name) => `/p/${name}`),
    'template',
    DEFAULT_RENAME_OPTIONS,
  );
};
const shown = () =>
  vi
    .mocked(toast)
    .mock.calls.map(([content]) => (content as { props?: { message: string } }).props?.message ?? content);

beforeEach(() => {
  resetTauriMock();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  useLibraryHistory.setState({ past: [], future: [] });
  disk.clear();
  folders.clear();
  Object.keys(flags).forEach((key) => delete flags[key]);
  lastRename = null;
  for (const name of ['a', 'b', 'c']) disk.set(`/p/${name}`, `photo ${name}`);
  mockDisk();
  useUIStore.setState({ activeView: 'library', libraryRefreshHandler: async () => list() });
  useLibraryStore.setState({ currentFolderPath: '/p', rootPaths: ['/p'], multiSelectedPaths: [] });
  list();
});

it('undoes and redoes a rename in order with the steps around it, and says how many photos', async () => {
  const before = files();
  flagStep('/p/a');
  await rename({ a: 'x1', b: 'x2', c: 'x3' });
  flagStep('/p/x2');
  const after = files();

  await undoLibraryChange();
  expect(flags).toEqual({ 'photo b': null });
  await undoLibraryChange();
  expect(files()).toEqual(before);
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo b': null, 'photo a': null });

  await redoLibraryChange();
  await redoLibraryChange();
  expect(files()).toEqual(after);
  await redoLibraryChange();
  expect(nextLibraryRedo()).toBeNull();
  await undoLibraryChange();
  await undoLibraryChange();
  expect(files()).toEqual(before);
  expect(shown()).toContain('library.navigator.undo.undone library.renameSteps.rename 3');
});

it('an older step finds its own photo again after two photos swapped names', async () => {
  flagStep('/p/a');
  await rename({ a: 'b', b: 'a' });
  await rename({ a: 'z' });
  await undoLibraryChange();
  await undoLibraryChange();
  await undoLibraryChange();
  expect(files()['/p/a']).toBe('photo a');
  expect(flags).toEqual({ 'photo a': null });
});

it('asks again for thumbnails and camera data of names that belong to other photos now', async () => {
  vi.stubGlobal('requestAnimationFrame', (run: () => void) => (queueMicrotask(run), 1));
  const asked = vi.fn();
  mockCommand('update_thumbnail_queue', (args) => asked(...(args?.paths as string[])));
  mockCommand(Invokes.ReadExifForPaths, (args) =>
    Object.fromEntries((args?.paths as string[]).map((path) => [path, { Model: disk.get(path) }])),
  );
  const show = async (...paths: string[]) => {
    asked.mockClear();
    requestThumbnails(paths);
    await vi.waitFor(() => expect(useLibraryStore.getState().exifByPath[paths[0]]).toBeDefined());
    paths.forEach(markGenerated);
    return useLibraryStore.getState().exifByPath[paths[0]].Model;
  };
  await show('/p/a', '/p/b', '/p/c');
  await rename({ a: 'b', b: 'a' });
  expect(await show('/p/a', '/p/b', '/p/c')).toBe('photo b');
  expect(asked).toHaveBeenCalledWith('/p/a', '/p/b');
  await undoLibraryChange();
  expect(await show('/p/a', '/p/b', '/p/c')).toBe('photo a');
  expect(asked).toHaveBeenCalledWith('/p/a', '/p/b');
  vi.unstubAllGlobals();
});

it('an older step still reaches a renamed and undone photo when another folder is open', async () => {
  flagStep('/p/a');
  await rename({ a: 'x1' });
  await undoLibraryChange();
  useLibraryStore.setState({ imageList: [] });
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
});

/** The Library's own actions, as a key press calls them. */
const act = (run: (actions: ReturnType<typeof useLibraryActions>) => void) => {
  let actions!: ReturnType<typeof useLibraryActions>;
  const root = createRoot(document.createElement('div'));
  const Harness = () => ((actions = useLibraryActions()), null);
  flushSync(() => root.render(createElement(Harness)));
  run(actions);
  root.unmount();
};
const flagPhoto = (path: string) => act((actions) => actions.handleSetFlag(ImageFlag.Pick, [path]));
const ratePhoto = (path: string, stars: number) => act((actions) => actions.handleRate(stars, [path]));
const later = (ms = 30) => new Promise((resolve) => setTimeout(resolve, ms));

it.each(['rename', 'undo'])(
  'a flag given during a swap (%s) goes to its photo, also when it is undone',
  async (when) => {
    const swap = { a: 'b', b: 'a' };
    if (when === 'undo') await rename(swap);
    let go = () => {};
    const files = new Promise<void>((resolve) => (go = resolve));
    onTestFinished(() => go());
    const swapFiles = () => moveOnDisk(['a', 'b'].map((name, i) => ({ from: `/p/${name}`, to: `/p/${'ba'[i]}` })));
    mockCommand(Invokes.RenameFiles, () => files.then(swapFiles));
    mockCommand(Invokes.TakeBackRename, () => files.then(() => ({ outcome: swapFiles(), left: [] })));
    const flagged = disk.get('/p/a')!;
    const running = when === 'undo' ? undoLibraryChange() : rename(swap);
    await later();
    flagPhoto('/p/a');
    await later();
    expect(flags).toEqual({});
    go();
    await running;
    await later();
    expect(flags).toEqual({ [flagged]: ImageFlag.Pick });
    await undoLibraryChange();
    expect(flags).toEqual({ [flagged]: null });
  },
);

it('what is done after a swap to the photos that the list shows stays with them while the Editor still opens one', async () => {
  const written: Record<string, string | undefined> = {};
  const edit = (path: string, what: string) =>
    queuePhotoWrite(path, async (now) => void (written[what] = disk.get(now)));
  let opened = () => {};
  const image = { path: '/p/a', isReady: true } as SelectedImage;
  useEditorStore.setState({ selectedImage: image });
  onTestFinished(() => useEditorStore.setState({ selectedImage: null }));
  const open = vi.fn(() => new Promise<void>((resolve) => (opened = resolve)));
  useUIStore.setState({ imageSelectHandler: open });
  mockCommand(Invokes.RenameFiles, () => {
    void edit('/p/a', 'before');
    return moveOnDisk(['a', 'b'].map((name, i) => ({ from: `/p/${name}`, to: `/p/${'ba'[i]}` })));
  });
  const running = rename({ a: 'b', b: 'a' });
  await vi.waitFor(() => expect(open).toHaveBeenCalled());
  const photo = followPhotos(['/p/a']);
  void edit('/p/a', 'after');
  await later();
  expect(written).toEqual({});
  opened();
  await running;
  await later();
  expect(written).toEqual({ before: 'photo a', after: 'photo b' });
  expect(photo.names()).toEqual(['/p/a']);
  photo.stop();
  useUIStore.setState({ imageSelectHandler: null });
});

/** A folder on a slow drive whose stars are still to be read; `answer` lets the oldest request end. */
const openUnread = async (stars: Record<string, number>) => {
  mockCommand(Invokes.SetRatingForPaths, (args) => {
    for (const path of args?.paths as string[]) stars[disk.get(path)!] = args?.rating as number;
  });
  const answers: (() => void)[] = [];
  mockCommand(Invokes.ReadPendingValues, (args) => {
    const read = (args?.paths as string[])
      .filter((path) => disk.has(path))
      .map((path) => ({ path, keywords: [], rating: stars[disk.get(path)!] ?? 0 }));
    return new Promise((done) => answers.push(() => done(read)));
  });
  const list = async () =>
    useLibraryStore.setState({
      imageList: [...disk.keys()]
        .sort()
        .map((path) => ({ path, keywords: [], is_pending: true }) as unknown as ImageFile),
      imageRatings: {},
    });
  useUIStore.setState({ libraryRefreshHandler: list });
  await list();
  const answer = async () => {
    answers.shift()?.();
    await later(5);
  };
  const answerAll = async () => {
    while (answers.length > 0) await answer();
  };
  return { answer, answerAll };
};
/** The stars in the list, by the content of the photos. */
const listedStars = () =>
  Object.fromEntries(
    Object.entries(useLibraryStore.getState().imageRatings).map(([path, rating]) => [disk.get(path), rating]),
  );

// #1287: 070 and 071 were read under their old names, and are not in the list yet.
it.each(['070', '200'])(
  'a star for %s given while a folder is read and two of its photos swap names reaches its photo',
  async (starred) => {
    disk.clear();
    for (let i = 0; i < 64 * 4; i++) disk.set(`/p/${`${i}`.padStart(3, '0')}`, `photo ${i}`);
    const stars: Record<string, number> = { 'photo 70': 1, 'photo 71': 4 };
    const { answer, answerAll } = await openUnread(stars);
    await answer();
    await answer();
    const renamed = rename({ '070': '071', '071': '070' });
    ratePhoto(`/p/${starred}`, 3);
    await renamed;
    await answerAll();
    const expected = { 'photo 70': 1, 'photo 71': 4, [`photo ${Number(starred)}`]: 3 };
    await vi.waitFor(() => expect(stars).toEqual(expected));
    expect(listedStars()).toEqual(expected);
    expect(useLibraryStore.getState().imageList.some((image) => image.is_pending)).toBe(false);
  },
);

it.each<Record<string, string>>([{ a: 'x' }, { a: 'b', b: 'z' }, { a: 'b', b: 'a' }])(
  'a star and a keyword that wait for the values of a photo reach it when it is renamed meanwhile (%o)',
  async (changes) => {
    const keywords: unknown[] = [];
    mockCommand(Invokes.AddKeywordsForPaths, (args) => {
      keywords.push((args?.paths as string[]).map((path) => disk.get(path)));
    });
    const stars: Record<string, number> = { 'photo a': 1, 'photo b': 3 };
    const { answer, answerAll } = await openUnread(stars);
    // The same stars again would take those of photo b away.
    ratePhoto('/p/a', 3);
    const added = editKeywords(['/p/a'], { add: [['Kyoto']] });
    await later(0);
    const renamed = rename(changes);
    await answer();
    await renamed;
    await answerAll();
    await added;
    await vi.waitFor(() => expect(listedStars()).toEqual({ 'photo a': 3, 'photo b': 3 }));
    expect(stars).toEqual({ 'photo a': 3, 'photo b': 3 });
    expect(keywords).toEqual([['photo a']]);
    expect(toast.warning).not.toHaveBeenCalled();
  },
);

it('a location, a keyword and Keep given during a rename go to the new name and are undone before it', async () => {
  const before = files();
  const calls = (command: Invokes) => invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
  let go = () => {};
  const renamed = new Promise<void>((resolve) => (go = resolve));
  mockCommand(Invokes.RenameFiles, () => renamed.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x1' }])));
  mockCommand(Invokes.SetLocationForPaths, (args) =>
    Object.fromEntries((args?.paths as string[]).map((path) => [path, { gps: null, removed: false }])),
  );
  for (const command of [Invokes.RestoreLocations, Invokes.AddKeywordsForPaths, Invokes.RemoveKeywordsForPaths])
    mockCommand(command, () => undefined);
  const running = rename({ a: 'x1' });
  await later();
  const given = [
    setLocation({ lat: 1, lon: 2 }, ['/p/a']),
    editKeywords(['/p/a'], { add: [['Sea']] }),
    setPhotoFlags([{ path: '/p/a', flag: ImageFlag.Pick }], 'keep'),
  ];
  await later();
  expect(calls(Invokes.SetLocationForPaths)).toEqual([]);
  flagStep('/p/b');
  go();
  await Promise.all([running, ...given]);
  expect(calls(Invokes.SetLocationForPaths)).toEqual([{ paths: ['/p/x1'], gps: { lat: 1, lon: 2 } }]);
  expect(calls(Invokes.AddKeywordsForPaths)).toEqual([expect.objectContaining({ paths: ['/p/x1'] })]);
  expect(calls(Invokes.SetFlagForPaths)).toEqual([{ paths: ['/p/x1'], flag: ImageFlag.Pick }]);
  expect(nextLibraryUndo()?.label).toBe('flag /p/b');
  for (let step = 0; step < 4; step++) await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/x1': 'photo a' });
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

it.each(['a keyword', 'stars'])(
  '%s for a photo that is deleted meanwhile never goes to one that took its name',
  async (given) => {
    const written = (command: Invokes) =>
      invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
    for (const command of [Invokes.AddKeywordsForPaths, Invokes.SetRatingForPaths])
      mockCommand(command, () => undefined);
    const names = Promise.withResolvers<void>();
    mockCommand(Invokes.RenameFiles, () => names.promise.then(() => moveOnDisk([{ from: '/p/b', to: '/p/a' }])));
    const running = rename({ a: 'b', b: 'a' });
    await later();
    const edit = given === 'stars' ? ratePhoto('/p/a', 3) : editKeywords(['/p/a'], { add: [['Sea']] });
    startRename({ '/p/a': null })();
    await later();
    names.resolve();
    await Promise.all([running, edit]);
    await later();
    expect(written(Invokes.AddKeywordsForPaths)).toEqual([]);
    expect(written(Invokes.SetRatingForPaths)).toEqual([]);
    expect(toast.error).toHaveBeenCalled();
  },
);

it('an undo pressed after an IPTC change that waits for a rename drops the change, not the rename', async () => {
  let go = () => {};
  const renamed = new Promise<void>((resolve) => (go = resolve));
  mockCommand(Invokes.RenameFiles, () => renamed.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x1' }])));
  const running = rename({ a: 'x1' });
  await later();
  const names = inValueOrder(Date.now(), (edit) => namesNow(['/p/a'], edit));
  await undoLibraryChange();
  go();
  await running;
  expect(await names).toBeNull();
  expect(files()).toMatchObject({ '/p/x1': 'photo a' });
});

it('photos chosen while the list is read after a rename stay chosen', async () => {
  let isRead = () => {};
  useUIStore.setState({
    libraryRefreshHandler: () => new Promise<void>((resolve) => (isRead = () => (list(), resolve()))),
  });
  useLibraryStore.setState({ multiSelectedPaths: ['/p/a'] });
  const running = rename({ a: 'x1' });
  await later();
  useLibraryStore.setState({ multiSelectedPaths: ['/p/a', '/p/b'], libraryActivePath: '/p/b' });
  isRead();
  await running;
  const { multiSelectedPaths, libraryActivePath } = useLibraryStore.getState();
  expect([multiSelectedPaths, libraryActivePath]).toEqual([['/p/x1', '/p/b'], '/p/b']);
});

it('a keyword given during a swap goes to its photo, also when it is undone', async () => {
  const keywords: Record<string, string[]> = {};
  const set = (paths: unknown, change: (now: string[]) => string[]) => {
    for (const path of paths as string[]) keywords[disk.get(path)!] = change(keywords[disk.get(path)!] ?? []);
  };
  mockCommand(Invokes.AddKeywordsForPaths, (args) => set(args?.paths, (now) => [...now, 'sea']));
  mockCommand(Invokes.RemoveKeywordsForPaths, (args) => set(args?.paths, () => []));
  let go = () => {};
  const files = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  mockCommand(Invokes.RenameFiles, () =>
    files.then(() => moveOnDisk(['a', 'b'].map((name, i) => ({ from: `/p/${name}`, to: `/p/${'ba'[i]}` })))),
  );
  const running = rename({ a: 'b', b: 'a' });
  await later();
  const given = editKeywords(['/p/a'], { add: [['sea']] });
  await later();
  expect(keywords).toEqual({});
  go();
  await Promise.all([running, given]);
  expect(keywords).toEqual({ 'photo a': ['sea'] });
  await undoLibraryChange();
  expect(keywords).toEqual({ 'photo a': [] });
});

it.each([
  ['a keyword', Invokes.AddKeywordsForPaths, () => editKeywords(['/p/a'], { add: [['sea']] })],
  ['Keep', Invokes.SetFlagForPaths, () => setPhotoFlags([{ path: '/p/a', flag: ImageFlag.Pick }], 'keep')],
  ['a location', Invokes.SetLocationForPaths, () => setLocation({ lat: 1, lon: 2 }, ['/p/a'])],
])('a swap waits for %s already on the way to the disk', async (_what, command, give) => {
  let write = () => {};
  const reached: unknown[] = [];
  mockCommand(
    command,
    (args) =>
      new Promise((resolve) => {
        write = () => {
          reached.push(...(args?.paths as string[]).map((path) => disk.get(path)));
          resolve([]);
        };
      }),
  );
  const given = give();
  await later();
  const running = rename({ a: 'b', b: 'a' });
  await later();
  write();
  await Promise.all([given, running]);
  expect(reached).toEqual(['photo a']);
  expect(files()).toMatchObject({ '/p/a': 'photo b', '/p/b': 'photo a' });
});

it('a keyword given while a move still waits for a flag to be saved reaches the moved photo', async () => {
  const reached: unknown[] = [];
  mockCommand(Invokes.AddKeywordsForPaths, (args) => {
    reached.push(...(args?.paths as string[]).map((path) => disk.get(path)));
    return [];
  });
  let save = () => {};
  mockCommand(Invokes.SetFlagForPaths, () => new Promise<void>((resolve) => (save = resolve)));
  flagPhoto('/p/b');
  const moving = moveFiles(['/p/a'], '/q');
  await later();
  const given = editKeywords(['/p/a', '/p/c'], { add: [['sea']] });
  await later();
  expect(disk.has('/p/a')).toBe(true);
  save();
  await Promise.all([moving, given]);
  expect(reached).toEqual(['photo a', 'photo c']);
});

it('a keyword change that waited for a rename still knows its photos when another folder is open', async () => {
  const { assignKeyword } = await import('../libraryOps');
  const tagged: Record<string, boolean> = { 'photo b': true };
  const set = (paths: unknown, to: boolean) => {
    for (const path of paths as string[]) tagged[disk.get(path)!] = to;
  };
  mockCommand(Invokes.AddKeywordsForPaths, (args) => set(args?.paths, true));
  mockCommand(Invokes.RemoveKeywordsForPaths, (args) => set(args?.paths, false));
  useLibraryStore.setState(({ imageList }) => ({
    imageList: imageList.map((image) => (image.path === '/p/b' ? { ...image, keywords: [['sea']] } : image)),
  }));
  let go = () => {};
  const files = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  mockCommand(Invokes.RenameFiles, () => files.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x' }])));
  const running = rename({ a: 'x' });
  await later();
  const assigned = assignKeyword(['/p/b', '/p/c'], ['sea']);
  await later();
  useUIStore.setState({ libraryRefreshHandler: async () => {} });
  useLibraryStore.setState({ currentFolderPath: '/q', imageList: [] });
  go();
  await Promise.all([running, assigned]);
  await undoLibraryChange();
  expect(tagged).toEqual({ 'photo b': true, 'photo c': false });
});

it('a keyword removed during a rename is removed also when another folder is open by then', async () => {
  const removed = vi.fn();
  mockCommand(Invokes.RemoveKeywordsForPaths, (args) => removed(args?.paths));
  useLibraryStore.setState(({ imageList }) => ({
    imageList: imageList.map((image) => (image.path === '/p/c' ? { ...image, keywords: [['sea']] } : image)),
  }));
  let go = () => {};
  const files = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  mockCommand(Invokes.RenameFiles, () => files.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x' }])));
  const running = rename({ a: 'x' });
  await later();
  const given = editKeywords(['/p/c'], { remove: [['sea']] });
  await later();
  useUIStore.setState({ libraryRefreshHandler: async () => {} });
  useLibraryStore.setState({ currentFolderPath: '/q', imageList: [] });
  go();
  await Promise.all([running, given]);
  expect(removed).toHaveBeenCalledWith(['/p/c']);
});

it('the message of a rename counts the photos, not their sidecars', async () => {
  mockCommand(Invokes.RenameFiles, () => {
    const images = [{ from: '/p/a', to: '/p/x' }];
    return { ...moveOnDisk(images), files: [...images, { from: '/p/a.rrdata', to: '/p/x.rrdata' }] };
  });
  await rename({ a: 'x' });
  const [content] = vi.mocked(toast.success).mock.calls[0];
  const message = (content as (props: object) => { props: { message: string } })({}).props.message;
  expect(message).toBe('modals.renameFile.renamed 1');
});

it('an undo pressed after a flag that waits for a rename drops the flag, not the rename', async () => {
  let go = () => {};
  const files = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  mockCommand(Invokes.RenameFiles, () => files.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x1' }])));
  const running = rename({ a: 'x1' });
  await later();
  flagPhoto('/p/a');
  const undone = undoLibraryChange();
  go();
  await Promise.all([running, undone]);
  await later();
  expect(flags).toEqual({});
  expect(disk.get('/p/x1')).toBe('photo a');
});

it('an undo pressed while names are being swapped waits, and takes back the swap, not an older step', async () => {
  const before = files();
  flagStep('/p/a');
  const running = rename({ a: 'b', b: 'a' });
  const undone = undoLibraryChange();
  await running;
  await undone;
  expect(files()).toEqual(before);
  expect(flags).toEqual({});
  expect(nextLibraryUndo()?.label).toBe('flag /p/a');
});

it.each([1, 3])('%i undos pressed during a rename take back what was done since, then the rename', async (presses) => {
  const before = files();
  flagStep('/p/a');
  let go = () => {};
  const renamed = new Promise<void>((resolve) => (go = resolve));
  mockCommand(Invokes.RenameFiles, () => renamed.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x1' }])));
  const running = rename({ a: 'x1' });
  await later();
  flagStep('/p/b');
  const undone = Array.from({ length: presses }, () => undoLibraryChange());
  go();
  await Promise.all([running, ...undone]);
  await vi.waitFor(() => expect(flags).toEqual({ 'photo b': null }));
  if (presses === 1) {
    expect(disk.get('/p/x1')).toBe('photo a');
    await undoLibraryChange();
  }
  await vi.waitFor(() => expect(nextLibraryUndo()?.label).toBe('flag /p/a'));
  await later();
  expect(files()).toEqual(before);
  expect(flags).toEqual({ 'photo b': null });
  await redoLibraryChange();
  await redoLibraryChange();
  expect(disk.get('/p/x1')).toBe('photo a');
  expect(nextLibraryUndo()?.label).toBe('flag /p/b');
});

it('a second rename given while names move up reaches the photo that was chosen', async () => {
  let go = () => {};
  const renamed = new Promise<void>((resolve) => (go = resolve));
  mockCommand(Invokes.RenameFiles, () =>
    renamed.then(() =>
      moveOnDisk([
        { from: '/p/b', to: '/p/c' },
        { from: '/p/a', to: '/p/b' },
      ]),
    ),
  );
  const first = rename({ b: 'c', a: 'b' });
  const second = renamePhotos(['/p/b'], 'x', DEFAULT_RENAME_OPTIONS);
  go();
  await Promise.all([first, second]);
  expect(invoke.mock.calls.filter(([name]) => name === Invokes.RenameFiles).at(-1)?.[1]).toMatchObject({
    paths: ['/p/c'],
  });
});

it('an undo that waited too long for a rename does not swallow the next one', async () => {
  let go = () => {};
  const renamed = new Promise<void>((resolve) => (go = resolve));
  mockCommand(Invokes.RenameFiles, () => renamed.then(() => moveOnDisk([{ from: '/p/a', to: '/p/x1' }])));
  const running = rename({ a: 'x1' });
  await later();
  flagStep('/p/b');
  const now = Date.now();
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now);
  onTestFinished(() => clock.mockRestore());
  const first = undoLibraryChange();
  clock.mockReturnValue(now + 20_000);
  const second = undoLibraryChange();
  go();
  await Promise.all([running, first, second]);
  expect(flags).toEqual({ 'photo b': null });
  expect(disk.get('/p/x1')).toBe('photo a');
});

it('an undo pressed during a rename that fails does not take back an older step', async () => {
  flagStep('/p/a');
  mockCommand(Invokes.RenameFiles, () => Promise.reject(new Error('collide')));
  const running = rename({ a: 'b' });
  const undone = undoLibraryChange();
  await running;
  await undone;
  expect(flags).toEqual({});
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
});

it('a photo whose old name is taken stays and is named; no older step runs until the name is free', async () => {
  flagStep('/p/a');
  await rename({ a: 'x1', b: 'x2' });
  disk.set('/p/a', 'a new photo');
  list();
  await undoLibraryChange();
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/a': 'a new photo', '/p/x1': 'photo a', '/p/b': 'photo b' });
  expect(toast.warning).toHaveBeenLastCalledWith('library.renameSteps.taken x1');
  expect(flags).toEqual({});

  disk.delete('/p/a');
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/a': 'photo a' });
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
});

it('a photo that changed or is gone stays out, and older steps leave it alone', async () => {
  flagStep('/p/b');
  flagStep('/p/a');
  await rename({ a: 'x1', b: 'x2', c: 'x3' });
  disk.set('/p/x1', 'edited elsewhere');
  disk.delete('/p/x3');
  await undoLibraryChange();
  expect(files()).toEqual({ '/p/x1': 'edited elsewhere', '/p/b': 'photo b' });
  expect(vi.mocked(toast.warning).mock.calls).toEqual([
    ['library.renameSteps.changed x1'],
    ['library.renameSteps.gone x3'],
  ]);
  expect(shown()).toContain('library.navigator.undo.undone library.renameSteps.rename 1');
  await undoLibraryChange();
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo b': null });
});

it('older steps end when another photo has the name of one that changed', async () => {
  flagStep('/p/a');
  await rename({ a: 'x1', b: 'x2' });
  disk.set('/p/x1', 'edited elsewhere');
  disk.set('/p/a', 'a new photo');
  list();
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/b': 'photo b' });
  await undoLibraryChange();
  expect(flags).toEqual({});
});

it('the undo in the rename dialog is a step of its own once other steps came after the rename', async () => {
  const before = files();
  await rename({ a: 'x1' });
  const renamed = files();
  flagStep('/p/x1');
  await undoLastRename();
  expect(files()).toEqual(before);

  await undoLibraryChange();
  expect(files()).toEqual(renamed);
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
  await undoLastRename();
  expect(files()).toEqual(before);
  expect(useLibraryHistory.getState().past).toEqual([]);
});

it('a renamed folder goes back with its place in the library, and older steps in it still work', async () => {
  const save = vi.fn(async (appSettings: AppSettings) => useSettingsStore.setState({ appSettings }));
  useSettingsStore.setState({
    appSettings: { rootFolders: ['/p'], pinnedFolders: ['/p', '/other'] } as AppSettings,
    handleSettingsChange: save,
  });
  const before = files();
  const places = () => {
    const { rootPaths, currentFolderPath } = useLibraryStore.getState();
    const { rootFolders, pinnedFolders } = useSettingsStore.getState().appSettings!;
    return { rootPaths, currentFolderPath, rootFolders, pinnedFolders };
  };
  flagStep('/p/a');
  await renameFolder('/p', 'q');
  expect(files()).toMatchObject({ '/q/a': 'photo a' });
  expect(places()).toEqual({
    rootPaths: ['/q'],
    currentFolderPath: '/q',
    rootFolders: ['/q'],
    pinnedFolders: ['/other', '/q'],
  });
  await undoLibraryChange();
  expect(files()).toEqual(before);
  expect(places()).toMatchObject({ rootPaths: ['/p'], currentFolderPath: '/p', pinnedFolders: ['/other', '/p'] });
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
  await redoLibraryChange();
  await redoLibraryChange();
  expect(files()).toMatchObject({ '/q/a': 'photo a' });
});

const moveByDate = async (...paths: string[]) => {
  await requestDateFolderMove(paths, async () => list(), vi.fn());
  await useUIStore.getState().confirmModalState.onConfirm?.();
};

it('photos moved to date folders go back, their new folders go away, and a redo brings both back', async () => {
  Object.assign(dates, { a: '2025', b: '2026', c: '2026' });
  folders.add('/lib/2025');
  const before = files();
  flagStep('/p/a');
  await moveByDate('/p/a', '/p/b', '/p/c');
  const after = files();
  expect(after).toMatchObject({ '/lib/2025/a': 'photo a', '/lib/2026/b': 'photo b' });
  useLibraryStore.setState({ currentFolderPath: '/lib/2026' });

  await undoLibraryChange();
  expect(files()).toEqual(before);
  expect([...folders]).toEqual(['/lib/2025']);
  expect(useLibraryStore.getState().currentFolderPath).toBe('/p');
  expect(shown()).toContain('library.navigator.undo.undone library.renameSteps.moveByDate 3');
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });

  await redoLibraryChange();
  await redoLibraryChange();
  expect(files()).toEqual(after);
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

/** A keyword whose write ends when the answer is called, and the photos that it reached. */
const slowKeyword = () => {
  const reached: unknown[] = [];
  let write = () => {};
  mockCommand(
    Invokes.AddKeywordsForPaths,
    (args) =>
      new Promise((resolve) => {
        write = () => {
          reached.push(...(args?.paths as string[]).map((path) => disk.get(path)));
          resolve([]);
        };
      }),
  );
  return { reached, write: () => write() };
};

it('a folder is renamed after a keyword that was given while it waited for a flag to be saved', async () => {
  const { reached, write } = slowKeyword();
  let save = () => {};
  mockCommand(Invokes.SetFlagForPaths, () => new Promise<void>((resolve) => (save = resolve)));
  flagPhoto('/p/b');
  const renaming = renameFolder('/p', 'q');
  await later();
  const given = editKeywords(['/p/a'], { add: [['sea']] });
  await later();
  save();
  await later();
  write();
  await Promise.all([renaming, given]);
  expect(reached).toEqual(['photo a']);
  expect(files()).toMatchObject({ '/q/a': 'photo a' });
});

it('a redo of a move to date folders waits for a keyword that is being written', async () => {
  Object.assign(dates, { a: '2026' });
  await moveByDate('/p/a');
  await undoLibraryChange();
  const { reached, write } = slowKeyword();
  const given = editKeywords(['/p/a'], { add: [['sea']] });
  await later();
  const redone = redoLibraryChange(nextLibraryRedo()!);
  await later();
  write();
  await Promise.all([given, redone]);
  expect(reached).toEqual(['photo a']);
  expect(files()).toMatchObject({ '/lib/2026/a': 'photo a' });
});

it('Redo pressed while a newer keyword is being written does nothing, as after a star', async () => {
  Object.assign(dates, { a: '2026' });
  await moveByDate('/p/a');
  await undoLibraryChange();
  const { reached, write } = slowKeyword();
  const given = editKeywords(['/p/a'], { add: [['sea']] });
  await later();
  const redone = redoLibraryChange();
  await later();
  write();
  await Promise.all([given, redone]);
  expect(reached).toEqual(['photo a']);
  expect(files()).toMatchObject({ '/p/a': 'photo a' });
});

it('an undo pressed while photos move to date folders takes back what was done since', async () => {
  Object.assign(dates, { a: '2026' });
  const moveOnDrive = invoke.getMockImplementation()!;
  let go = () => {};
  const moved = new Promise<void>((resolve) => (go = resolve));
  invoke.mockImplementation(async (command, args) => {
    if (command === Invokes.MovePhotosToDateFolders) await moved;
    return moveOnDrive(command, args);
  });
  const running = moveByDate('/p/a');
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith(Invokes.MovePhotosToDateFolders, expect.anything()));
  await later();
  flagStep('/p/b');
  const undone = undoLibraryChange();
  go();
  await Promise.all([running, undone]);
  expect(flags).toEqual({ 'photo b': null });
  expect(files()).toMatchObject({ '/lib/2026/a': 'photo a' });
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/a': 'photo a' });
});

it('of the photos in date folders, one that cannot go back does not hold back the others', async () => {
  Object.assign(dates, { a: '2026', b: '2026', c: '2026' });
  await moveByDate('/p/a', '/p/b', '/p/c');
  disk.set('/p/a', 'a new photo');
  disk.delete('/lib/2026/c');
  await undoLibraryChange();
  expect(files()).toEqual({ '/p/a': 'a new photo', '/p/b': 'photo b', '/lib/2026/a': 'photo a' });
  expect(toast.warning).toHaveBeenCalledWith('library.renameSteps.taken a');
  expect(toast.warning).toHaveBeenCalledWith('library.renameSteps.gone c');
  expect(toast.error).not.toHaveBeenCalled();
});

it('keeps the step while the photos cannot be read', async () => {
  await rename({ a: 'x1' });
  mockCommand(Invokes.TakeBackRename, () => Promise.reject(new Error('Could not read /p/x1')));
  await undoLibraryChange();
  expect(nextLibraryUndo()).not.toBeNull();
  expect(invoke).toHaveBeenCalledWith(Invokes.TakeBackRename, expect.objectContaining({ undo: true }));
});

it('the undo in the message of a rename never takes back another rename', async () => {
  const undoInMessage = async (index: number) => {
    const message = vi.mocked(toast.success).mock.calls[index][0] as unknown as (props: object) => {
      props: { onUndo(): void };
    };
    message({}).props.onUndo();
    await new Promise((resolve) => setTimeout(resolve, 20));
  };
  await rename({ a: 'x1' });
  const first = files();
  await rename({ b: 'x2' });
  const both = files();
  await undoInMessage(0);
  expect(files()).toEqual(both);
  await undoLibraryChange();
  await undoInMessage(1);
  expect(files()).toEqual(first);
  await undoInMessage(0);
  expect(files()['/p/a']).toBe('photo a');
});

/** Presses the button of the newest message. */
const pressToast = () => {
  const content = vi.mocked(toast).mock.calls.at(-1)![0] as { props: { action: string; onAction: () => void } };
  content.props.onAction();
  return content.props.action;
};

it('a rename that can not be undone can be cleared away, with the older steps that would reach other photos', async () => {
  flagStep('/p/a');
  await rename({ a: 'x1' });
  disk.set('/p/a', 'a new photo');
  list();
  await undoLibraryChange();
  expect(shown().at(-1)).toBe('library.navigator.undo.stuck library.renameSteps.rename 1');
  expect(pressToast()).toBe('library.navigator.undo.forget');
  expect(nextLibraryUndo()).toBeNull();
  expect(flags).toEqual({});
});

it('after an undo of a swap that broke off, no older step is left that would reach the other photo', async () => {
  flagStep('/p/a');
  await rename({ a: 'b', b: 'a' });
  mockCommand(Invokes.TakeBackRename, () => Promise.reject(new Error('taking too long')));
  await undoLibraryChange();
  expect(pressToast()).toBe('library.navigator.undo.forget');
  await undoLibraryChange();
  expect(flags).toEqual({});
});

it('a move to date folders whose undo broke off is not skipped alone', async () => {
  flagStep('/p/a');
  Object.assign(dates, { a: '2025' });
  await moveByDate('/p/a');
  mockCommand(Invokes.PhotoStamps, () => Promise.reject(new Error('taking too long')));
  await undoLibraryChange();
  expect(pressToast()).toBe('library.navigator.undo.forget');
  await undoLibraryChange();
  expect(flags).toEqual({});
});

it('a step that moves no files can be skipped alone', async () => {
  flagStep('/p/a');
  recordLibraryChange({ label: 'stuck', undo: async () => false, redo: async () => true });
  await undoLibraryChange();
  expect(nextLibraryUndo()?.label).toBe('stuck');
  expect(pressToast()).toBe('library.navigator.undo.skip');
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
});

it('renamed and moved photos stay in the review results, also after undo', async () => {
  useReviewStore.setState({
    groups: {
      duplicates: null,
      culling: [{ reason: 'similar', paths: ['/p/a', '/p/b'], best: '/p/a', scores: { '/p/a': 9, '/p/b': 4 } }],
    },
    suggestedRejects: ['/p/b'],
  });
  onTestFinished(() => useReviewStore.setState({ groups: { duplicates: null, culling: null }, suggestedRejects: [] }));
  const before = useReviewStore.getState().groups;
  await rename({ a: 'x1', b: 'x2' });
  expect(useReviewStore.getState().groups.culling).toEqual([
    { reason: 'similar', paths: ['/p/x1', '/p/x2'], best: '/p/x1', scores: { '/p/x1': 9, '/p/x2': 4 } },
  ]);
  expect(useReviewStore.getState().suggestedRejects).toEqual(['/p/x2']);
  expect(reviewPaths(reviewViewId('culling'))).toEqual(['/p/x1', '/p/x2']);
  await undoLibraryChange();
  expect(useReviewStore.getState().groups).toEqual(before);

  Object.assign(dates, { a: '2025', b: '2025' });
  await moveByDate('/p/a', '/p/b');
  expect(reviewPaths(reviewViewId('culling'))).toEqual(['/lib/2025/a', '/lib/2025/b']);
  await undoLibraryChange();
  expect(useReviewStore.getState().groups).toEqual(before);
});

/** A command that ends when `go` is called, also at the end of the test. */
const held = (command: Invokes, result: () => unknown) => {
  let go = () => {};
  const ended = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  mockCommand(command, () => ended.then(result));
  return () => go();
};

it('explains why a later step prevents taking back a swap and keeps the undo order', async () => {
  const before = files();
  const go = held(Invokes.RenameFiles, () =>
    moveOnDisk([
      { from: '/p/a', to: '/p/b' },
      { from: '/p/b', to: '/p/a' },
    ]),
  );
  const running = rename({ a: 'b', b: 'a' });
  await later();
  const undone = undoLibraryChange();
  flagStep('/p/b');
  go();
  await Promise.all([running, undone]);
  expect(toast.info).toHaveBeenCalledWith('library.navigator.undo.interrupted');
  expect(nextLibraryUndo()?.label).toBe('flag /p/b');
  await undoLibraryChange();
  expect(flags).toEqual({ 'photo a': null });
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

it('takes a rename back although a flag for another photo already waits for it', async () => {
  const before = files();
  const go = held(Invokes.RenameFiles, () => moveOnDisk([{ from: '/p/a', to: '/p/x1' }]));
  const running = rename({ a: 'x1' });
  await later();
  const undone = undoLibraryChange();
  const kept = setPhotoFlags([{ path: '/p/b', flag: ImageFlag.Pick }], 'keep');
  go();
  await Promise.all([running, undone, kept]);
  expect(files()).toEqual(before);
  expect(flags).toEqual({ 'photo b': ImageFlag.Pick });
  expect(toast.info).not.toHaveBeenCalled();
});

// #990
it('an undo that waited too long for a rename says that it was not carried out', async () => {
  const go = held(Invokes.RenameFiles, () => moveOnDisk([{ from: '/p/a', to: '/p/x1' }]));
  const running = rename({ a: 'x1' });
  await later();
  const now = Date.now();
  const clock = vi.spyOn(Date, 'now').mockReturnValue(now);
  onTestFinished(() => clock.mockRestore());
  const undone = undoLibraryChange();
  clock.mockReturnValue(now + 20_000);
  go();
  await Promise.all([running, undone]);
  expect(disk.get('/p/x1')).toBe('photo a');
  expect(toast.info).toHaveBeenCalledWith('library.navigator.undo.tooLate', expect.anything());
});

it('a command that waits too long for a move names the move, not a save', async () => {
  vi.useFakeTimers();
  onTestFinished(() => void vi.useRealTimers());
  let go = () => {};
  const moving = moveWithEdits(
    ['/p/b'],
    () => new Promise<void>((resolve) => (go = resolve)),
    () => ({}),
  );
  await vi.advanceTimersByTimeAsync(10);
  const errors: string[] = [];
  const undone = moveWithEdits(
    ['/p/a', '/p/b'],
    () => Promise.resolve(),
    () => ({}),
  ).catch((err) => errors.push(err.message));
  await vi.advanceTimersByTimeAsync(31_000);
  await undone;
  expect(errors).toEqual(['library.renameSteps.stillRunning']);
  go();
  await vi.advanceTimersByTimeAsync(100);
  await moving;
});

it('the shortcut for a keyword that the photo has takes it away, also when the photo is moved out of the folder', async () => {
  const sent: Array<[string, unknown]> = [];
  for (const command of [Invokes.AddKeywordsForPaths, Invokes.RemoveKeywordsForPaths])
    mockCommand(command, (args) => void sent.push([command, args?.paths]));
  useLibraryStore.setState(({ imageList }) => ({
    imageList: imageList.map((image) => (image.path === '/p/a' ? { ...image, keywords: [['sea']] } : image)),
  }));
  let go = () => {};
  const moving = moveWithEdits(
    ['/p/a'],
    () => new Promise<void>((resolve) => (go = resolve)),
    () => ({ '/p/a': '/q/a' }),
  );
  await later();
  const toggled = toggleKeyword(['sea'], ['/p/a']);
  await later();
  moveOnDisk([{ from: '/p/a', to: '/q/a' }]);
  list();
  useLibraryStore.setState(({ imageList }) => ({ imageList: imageList.filter(({ path }) => path !== '/q/a') }));
  go();
  await Promise.all([moving, toggled]);
  expect(sent).toEqual([[Invokes.RemoveKeywordsForPaths, ['/q/a']]]);
  await undoLibraryChange();
  expect(sent.at(-1)).toEqual([Invokes.AddKeywordsForPaths, ['/q/a']]);
});

it.each([
  ['keeps its date', '2026', { '/lib/2026/x': 'photo a' }],
  ['has another date by then', '2027', { '/p/x': 'photo a' }],
])('a move to date folders confirmed during a rename finds the photo that %s', async (_, date, expected) => {
  Object.assign(dates, { a: '2026', x: date });
  const go = held(Invokes.RenameFiles, () => moveOnDisk([{ from: '/p/a', to: '/p/x' }]));
  await requestDateFolderMove(['/p/a'], async () => list(), vi.fn());
  const running = rename({ a: 'x' });
  await later();
  const moved = useUIStore.getState().confirmModalState.onConfirm?.();
  await later();
  go();
  await Promise.all([running, moved]);
  expect(files()).toMatchObject(expected);
  expect(vi.mocked(toast.error)).toHaveBeenCalledTimes(date === '2026' ? 0 : 1);
  if (date !== '2026') return;
  await undoLibraryChange();
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/a': 'photo a' });
});

// #1295: an undo goes through the steps in the order in which the files changed.
/** Keywords on the photos, by their content. Taking one from a photo that has none shows as `wrong`. */
const keywordsOnDisk = () => {
  const on: Record<string, string> = {};
  const set = (paths: unknown, change: (photo: string) => void) =>
    (paths as string[]).forEach((path) => change(disk.get(path) ?? `nothing at ${path}`));
  mockCommand(Invokes.AddKeywordsForPaths, (args) => set(args?.paths, (photo) => void (on[photo] = 'sea')));
  mockCommand(Invokes.RemoveKeywordsForPaths, (args) =>
    set(args?.paths, (photo) => void (photo in on ? delete on[photo] : (on[photo] = 'wrong'))),
  );
  return on;
};
const giveKeyword = (path: string) => editKeywords([path], { add: [['sea']] });
const swap = { a: 'b', b: 'a' };
const swapped = { '/p/a': 'photo b', '/p/b': 'photo a' };
const notSwapped = { '/p/a': 'photo a', '/p/b': 'photo b' };
const undoAll = async () => {
  while (nextLibraryUndo()) await undoLibraryChange();
};
/** Photo c is moved, and the list is read again until the answer is called. */
const moveWithSlowList = async () => {
  let go = () => {};
  const isRead = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  useUIStore.setState({ libraryRefreshHandler: () => isRead.then(list) });
  const moving = moveFiles(['/p/c'], '/q');
  await later();
  return { moving, go };
};

it('a keyword written while a swap waits for a move comes before the swap', async () => {
  const keywords = keywordsOnDisk();
  const { moving, go } = await moveWithSlowList();
  const swapping = rename(swap);
  await later();
  await giveKeyword('/p/a');
  expect(keywords).toEqual({ 'photo a': 'sea' });
  go();
  await Promise.all([moving, swapping]);
  expect(files()).toMatchObject(swapped);
  await undoLibraryChange();
  expect(files()).toMatchObject(notSwapped);
  expect(keywords).toEqual({ 'photo a': 'sea' });
  await undoLibraryChange();
  expect(keywords).toEqual({});
  await redoLibraryChange();
  await redoLibraryChange();
  expect([files(), keywords]).toEqual([expect.objectContaining(swapped), { 'photo a': 'sea' }]);
});

it('an undo pressed while a swap waits for a move takes back the keyword given since, before the swap', async () => {
  const keywords = keywordsOnDisk();
  const { moving, go } = await moveWithSlowList();
  const swapping = rename(swap);
  await later();
  await giveKeyword('/p/a');
  const undone = undoLibraryChange();
  await later();
  go();
  await Promise.all([moving, swapping, undone]);
  expect(keywords).toEqual({});
  expect(files()).toMatchObject(swapped);
  await undoLibraryChange();
  expect(files()).toMatchObject({ ...notSwapped, '/q/c': 'photo c' });
});

it('a keyword that waits for the values of its photo when a swap begins comes after the swap', async () => {
  const keywords = keywordsOnDisk();
  const { answer, answerAll } = await openUnread({});
  const given = giveKeyword('/p/a');
  await later();
  const swapping = rename(swap);
  await answer();
  await swapping;
  await answerAll();
  await given;
  expect(keywords).toEqual({ 'photo a': 'sea' });
  await undoLibraryChange();
  expect([files(), keywords]).toEqual([expect.objectContaining(swapped), {}]);
  await undoLibraryChange();
  expect(files()).toMatchObject(notSwapped);
});

it('a keyword given while the undo of a move runs and a swap waits for it reaches its photo', async () => {
  const keywords = keywordsOnDisk();
  await moveFiles(['/p/c'], '/q');
  const go = held(Invokes.MoveFiles, () => {
    moveOnDisk([{ from: '/q/c', to: '/p/c' }]);
    return { moved: { '/q/c': '/p/c' }, error: null };
  });
  mockCommand(Invokes.VideoExistingFiles, (args) => args?.paths);
  const undone = undoLibraryChange();
  await later();
  const swapping = rename(swap);
  await later();
  const given = giveKeyword('/p/a');
  await later();
  go();
  await Promise.all([undone, swapping, given]);
  expect(files()).toMatchObject({ ...swapped, '/p/c': 'photo c' });
  expect(keywords).toEqual({ 'photo a': 'sea' });
  await undoAll();
  expect([files(), keywords]).toEqual([expect.objectContaining(notSwapped), {}]);
});

it('a swap waits for a text whose old values are still being read', async () => {
  const reached: unknown[] = [];
  let go = () => {};
  const isRead = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  const given = inValueOrder(Date.now(), async (edit) => {
    const names = await namesNow(['/p/a'], edit);
    await isRead;
    reached.push(...names!.map((path) => disk.get(path)));
  });
  await later();
  const swapping = rename(swap);
  await later();
  go();
  await Promise.all([given, swapping]);
  expect(reached).toEqual(['photo a']);
  expect(files()).toMatchObject(swapped);
});

it.each(['button', 'message'])(
  'a keyword that is being written to a swapped photo stays with it when the swap is undone by its %s',
  async (by) => {
    await rename(swap);
    const keywords = keywordsOnDisk();
    const write = held(Invokes.AddKeywordsForPaths, () => void (keywords[disk.get('/p/a')!] = 'sea'));
    const given = giveKeyword('/p/a');
    await later();
    const undone = by === 'button' ? undoLibraryChange(nextLibraryUndo()!) : undoLastRename();
    await later();
    write();
    await Promise.all([given, undone]);
    expect(keywords).toEqual({ 'photo b': 'sea' });
    expect(files()).toMatchObject(by === 'button' ? swapped : notSwapped);
    await undoAll();
    expect([files(), keywords]).toEqual([expect.objectContaining(notSwapped), {}]);
  },
);

it('a keyword given while the undo of a move still looks for the files is given after it', async () => {
  const keywords = keywordsOnDisk();
  await moveFiles(['/p/c'], '/q');
  useLibraryStore.setState({ currentFolderPath: '/q' });
  const go = held(Invokes.VideoExistingFiles, () => ['/q/c']);
  const undone = undoLibraryChange();
  await later();
  const given = giveKeyword('/q/c');
  await later();
  expect(keywords).toEqual({});
  go();
  await Promise.all([undone, given]);
  expect(files()).toMatchObject({ '/p/c': 'photo c' });
  expect(keywords).toEqual({ 'photo c': 'sea' });
  await undoLibraryChange();
  expect(keywords).toEqual({});
});

it('a keyword given while a redone move is listed again comes after the move', async () => {
  const keywords = keywordsOnDisk();
  mockCommand(Invokes.VideoExistingFiles, (args) => args?.paths);
  await moveFiles(['/p/c'], '/q');
  await undoLibraryChange();
  let go = () => {};
  const isRead = new Promise<void>((resolve) => (go = resolve));
  onTestFinished(() => go());
  useUIStore.setState({ libraryRefreshHandler: () => (list(), isRead) });
  const redone = redoLibraryChange();
  await later();
  await giveKeyword('/q/c');
  go();
  await redone;
  await undoLibraryChange();
  expect([files(), keywords]).toEqual([expect.objectContaining({ '/q/c': 'photo c' }), {}]);
  await undoLibraryChange();
  expect(files()).toMatchObject({ '/p/c': 'photo c' });
});

it('a keyword given while the rename of a folder waits for a star can be undone', async () => {
  const keywords = keywordsOnDisk();
  const before = files();
  const save = held(Invokes.SetFlagForPaths, () => undefined);
  flagPhoto('/p/a');
  const moving = renameFolder('/p', 'q');
  await later();
  const given = giveKeyword('/p/a');
  await later();
  save();
  await Promise.all([moving, given]);
  expect(keywords).toEqual({ 'photo a': 'sea' });
  await undoLibraryChange();
  expect(keywords).toEqual({});
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

it('a keyword given while a move to date folders is planned again can be undone', async () => {
  Object.assign(dates, { a: '2026', x: '2026' });
  const keywords = keywordsOnDisk();
  await requestDateFolderMove(['/p/a'], async () => list(), vi.fn());
  await rename({ a: 'x' });
  const before = files();
  const plan = held(Invokes.PreviewDateFolderMoves, () => planByDate(['/p/x']));
  const moving = useUIStore.getState().confirmModalState.onConfirm?.();
  await later();
  const given = giveKeyword('/p/x');
  await later();
  plan();
  await Promise.all([moving, given]);
  expect([files(), keywords]).toEqual([expect.objectContaining({ '/lib/2026/x': 'photo a' }), { 'photo a': 'sea' }]);
  await undoLibraryChange();
  expect(keywords).toEqual({});
  await undoLibraryChange();
  expect(files()).toEqual(before);
});

it('Culling and Duplicates wait for a swap that itself waits for a keyword', async () => {
  const keywords = keywordsOnDisk();
  const write = held(Invokes.AddKeywordsForPaths, () => void (keywords[disk.get('/p/a')!] = 'sea'));
  const given = giveKeyword('/p/a');
  await later();
  const swapping = rename(swap);
  await later();
  const read = valuesRead(['/p/a'], true);
  await later();
  write();
  await Promise.all([given, swapping]);
  expect(await read).toEqual(['/p/b']);
  expect(files()).toMatchObject(swapped);
  expect(keywords).toEqual({ 'photo a': 'sea' });
});
