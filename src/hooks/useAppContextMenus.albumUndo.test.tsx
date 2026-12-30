import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useLibraryActions } from './useLibraryActions';
import { findAlbumItem, useLibraryStore } from '../store/useLibraryStore';
import { albumParentId, useNavigatorStore } from '../store/useNavigatorStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';
import { RawStatus, type AlbumItem, type FolderNode, type SmartAlbum } from '../types/library';
import type { LibraryRootInfo } from '../types/organize';
import type { AppSettings } from '../types/settings';
import type { Option } from '../types/ui';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { resetAlbumSyncState } from '../utils/albums';
import { noteGonePhotos, noteNewPhotos } from '../utils/filterExitUndo';
import { redoLibraryChange, undoLibraryChange, useLibraryHistory } from '../utils/libraryUndo';

const { menu } = vi.hoisted(() => ({ menu: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
const { t } = vi.hoisted(() => ({
  t: (key: string, options?: { count?: number }) =>
    [key, options?.count].filter((part) => part !== undefined).join(' '),
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t }) }));
vi.mock('i18next', () => ({ default: { t, language: 'en' } }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn(), isActive: () => false }),
}));

const oldSmart: SmartAlbum = {
  type: 'smart',
  id: 'old-smart',
  name: 'Old smart',
  icon: 'star',
  rules: {
    version: 1,
    scope: { type: 'folder', path: '/photos' },
    filter: { colors: ['red'], rating: 3, rawStatus: RawStatus.All },
    search: { tags: ['sea'], text: '', mode: 'OR' },
    sort: { key: 'name', order: 'asc' },
    grouping: 'off',
  },
};

const startTree = (): AlbumItem[] =>
  [
    {
      type: 'group',
      id: 'trips',
      name: 'Trips',
      icon: 'plane',
      children: [
        { type: 'album', id: 'a', name: 'Alps', icon: 'mountain', images: ['/p/3.NEF', '/p/1.NEF', '/p/2.NEF?vc=1'] },
        { type: 'album', id: 'smart', name: 'Best', icon: 'star', images: [], kind: 'smart', rule: 'rating:>=4' },
      ],
    },
    { type: 'group', id: 'work', name: 'Work', icon: null, children: [] },
    { type: 'album', id: 'b', name: 'Birds', icon: null, images: ['/p/4.NEF'] },
    { type: 'album', id: 'c', name: 'Cats', icon: null, images: [] },
    oldSmart,
  ] as AlbumItem[];

const GONE = ['/p/1.NEF', '/p/2.NEF', '/p/2.NEF?vc=1'];

let tree: AlbumItem[] = [];
/** Files of deleted photos that exist, and folders that can't be read, as on a drive that is off. */
const disk = new Set<string>();
const offline = new Set<string>();

const listIn = (parent: string | null) => {
  if (parent === null) return tree;
  const group = findAlbumItem(tree, parent);
  if (group?.type !== 'group') throw 'Albums can only be placed inside a group';
  return group.children;
};

const sort = (items: AlbumItem[]) => {
  const key = (item: AlbumItem) => `${item.type === 'group' ? 0 : 1}${item.name.toLowerCase()}`;
  items.sort((a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
  items.forEach((item) => item.type === 'group' && sort(item.children));
};

const take = (id: string) => {
  const parent = albumParentId(tree, id);
  if (parent === undefined) return null;
  const list = listIn(parent);
  return {
    parent,
    item: list.splice(
      list.findIndex((item) => item.id === id),
      1,
    )[0],
  };
};

// Behaves like album_create, album_update, album_delete and album_restore in albums.rs.
const mockAlbums = () => {
  const command = <T,>(name: Invokes, run: (args: Record<string, unknown>) => T) =>
    mockCommand(name, (args) => {
      const result = run(structuredClone(args ?? {}));
      sort(tree);
      return structuredClone(result);
    });
  command(Invokes.GetAlbums, () => tree);
  command(Invokes.GetAlbumsSnapshot, () => ({ tree, revision: 0 }));
  command(Invokes.LibraryCounts, () => null);
  command(Invokes.AlbumCreate, ({ parent, name, kind }) => {
    const id = `new ${name}`;
    const item = kind === 'group' ? { type: 'group', id, name, children: [] } : { type: 'album', id, name, images: [] };
    listIn(parent as string | null).push(item as AlbumItem);
    return id;
  });
  command(Invokes.AlbumUpdate, ({ id, patch }) => {
    const { parent, ...values } = patch as { parent?: string | null };
    const item = findAlbumItem(tree, id as string);
    if (!item) throw 'This album no longer exists';
    Object.assign(item, values);
    if (parent !== undefined) listIn(parent).push(take(item.id)!.item);
  });
  command(Invokes.AlbumDelete, ({ ids }) => (ids as string[]).map(take).filter((removed) => removed !== null));
  command(Invokes.AlbumRestore, ({ items }) => {
    (items as Array<{ parent: string | null; item: AlbumItem }>)
      .reverse()
      .forEach(({ parent, item }) => listIn(parent && findAlbumItem(tree, parent) ? parent : null).push(item));
  });
};

const imagesOf = (id: string) => {
  const album = findAlbumItem(tree, id);
  return album?.type === 'album' ? album.images : null;
};

// Behaves like add_to_album, save_albums, video_existing_files and are_gone_from.
const mockPhotos = () => {
  mockCommand(Invokes.AddToAlbum, (args) => void imagesOf(args!.albumId as string)!.push(...(args!.paths as string[])));
  mockCommand(Invokes.AlbumRemove, ({ albumId, paths } = {}) => {
    const images = imagesOf(albumId as string)!;
    images.splice(0, images.length, ...images.filter((path) => !(paths as string[]).includes(path)));
  });
  mockCommand(Invokes.SaveAlbums, (args) => {
    tree = structuredClone(args!.tree as AlbumItem[]);
    return { tree: args!.tree, revision: 0 };
  });
  mockCommand(Invokes.VideoExistingFiles, (args) =>
    (args!.paths as string[]).filter((path) => disk.has(path.split('?vc=')[0])),
  );
  mockCommand('are_gone_from', ({ folder, paths } = {}) => {
    return !offline.has(folder as string) && !(paths as string[]).some((path) => disk.has(path));
  });
};

const hooks = () => {
  let menus!: ReturnType<typeof useAppContextMenus>;
  let actions!: ReturnType<typeof useLibraryActions>;
  function Probe() {
    menus = useAppContextMenus({} as UseAppContextMenusProps);
    actions = useLibraryActions(vi.fn());
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  return { menus, actions };
};

const event = {
  preventDefault: vi.fn(),
  stopPropagation: vi.fn(),
  clientX: 0,
  clientY: 0,
} as unknown as MouseEvent<HTMLElement>;

const shownMenu = () => menu.mock.calls.at(-1)![2] as Option[];
const albumMenu = (id: string) => {
  hooks().menus.handleAlbumTreeContextMenu(event, findAlbumItem(useLibraryStore.getState().albumTree, id));
  return shownMenu();
};
const entry = (options: Option[] | undefined, label: string) => {
  const found = options?.find((option) => option.label === label);
  if (!found) throw new Error(`No entry ${label} in ${options?.map((option) => option.label).join(', ')}`);
  return found;
};
const select = (...ids: string[]) => useNavigatorStore.setState({ selectedAlbumIds: ids });
const parentOf = (id: string) => albumParentId(tree, id);

/** Runs `change`, then checks that one undo gives the tree from before and one redo the changed one. */
const expectOneStep = async (change: () => unknown) => {
  const before = structuredClone(tree);
  await change();
  await vi.waitFor(() => expect(useLibraryHistory.getState().past).toHaveLength(1));
  const after = structuredClone(tree);
  expect(after).not.toEqual(before);
  await undoLibraryChange();
  expect(tree).toEqual(before);
  expect(useLibraryStore.getState().albumTree).toEqual(before);
  await redoLibraryChange();
  expect(tree).toEqual(after);
  expect(useLibraryStore.getState().albumTree).toEqual(after);
  await undoLibraryChange();
  expect(tree).toEqual(before);
  await redoLibraryChange();
  expect(tree).toEqual(after);
  expect(toast.error).not.toHaveBeenCalled();
};

beforeEach(() => {
  resetTauriMock();
  resetAlbumSyncState();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  tree = startTree();
  sort(tree);
  mockAlbums();
  mockPhotos();
  disk.clear();
  offline.clear();
  noteNewPhotos(GONE);
  useLibraryHistory.setState({ past: [], future: [] });
  useLibraryStore.setState({ albumTree: structuredClone(tree), activeAlbumId: null, rootPaths: [], imageList: [] });
  useUIStore.setState({ albumActionTarget: null });
  select();
});

const confirmDelete = (options: Option[], label: string) => entry(options, label).submenu!.at(-1)!.onClick!();

it.each([
  ['an album with its photos in order, its icon and its group', 'a', 'contextMenus.albums.deleteAlbum'],
  ['a smart album with its rule', 'smart', 'contextMenus.albums.deleteAlbum'],
  ['a smart album of the older kind with its rules', 'old-smart', 'library.smartAlbums.delete'],
  ['a group with everything in it', 'trips', 'contextMenus.albums.deleteGroup'],
])('undo of a delete brings back %s', async (_, id, label) => {
  await expectOneStep(() => confirmDelete(albumMenu(id), label));
  expect(findAlbumItem(tree, id)).toBeNull();
});

it('deletes all selected albums in one step, and the confirmation names their number', async () => {
  select('trips', 'a', 'b', 'deleted long ago');
  const options = albumMenu('b');
  const label = 'library.navigator.menu.deleteItems 3';
  expect(entry(options, label).submenu!.at(-1)!.label).toBe(label);
  await expectOneStep(() => confirmDelete(options, label));
  expect(tree.map(({ id }) => id)).toEqual(['work', 'c', 'old-smart']);
  expect(useNavigatorStore.getState().selectedAlbumIds).toEqual(['deleted long ago']);
});

it('acts on the clicked album alone when it is not part of the selection', async () => {
  select('a', 'b');
  await expectOneStep(() => confirmDelete(albumMenu('c'), 'contextMenus.albums.deleteAlbum'));
  expect([parentOf('a'), parentOf('b'), parentOf('c')]).toEqual(['trips', null, undefined]);
  expect(useNavigatorStore.getState().selectedAlbumIds).toEqual(['a', 'b']);
});

const lastMessage = () => JSON.stringify(vi.mocked(toast).mock.calls.at(-1)?.[0]);
const [P1, P2, COPY, P3] = ['/p/1.NEF', '/p/2.NEF', '/p/2.NEF?vc=1', '/p/3.NEF'];

it.each([
  ['a deleted photo stays out', [P1], [], [], [P3, COPY]],
  ['a deleted photo that came back under its name stays in', [P1], [P1], [], [P3, P1, COPY]],
  ['a deleted virtual copy stays out although its photo is there', [COPY], [P2], [], [P3, P1]],
  ['a copy stays out when only its photo came back', [P2], [P2], [], [P3, P1]],
  ['a copy that came back with its photo stays in', [P2], [P2, '/p/2.NEF.1.rrdata'], [], [P3, P1, COPY]],
  ['a drive that is off proves nothing', [P1], [], ['/p'], [P3, P1, COPY]],
])('undo of a delete: %s', async (_, gone, existing, off, left) => {
  await confirmDelete(albumMenu('a'), 'contextMenus.albums.deleteAlbum');
  noteGonePhotos(gone);
  existing.forEach((path) => disk.add(path));
  off.forEach((folder) => offline.add(folder));
  await undoLibraryChange();
  expect(imagesOf('a')).toEqual(left);
  const isLeftOut = left.length < 3;
  expect(lastMessage().includes('library.navigator.undo.leftOut 1')).toBe(isLeftOut);
  await redoLibraryChange();
  expect(lastMessage()).not.toContain('leftOut');
});

it('takes back only the newest step after New Album and Add copied to album', async () => {
  await hooks().actions.handleCreateAlbumItem('Fresh', 'album');
  const id = 'new Fresh';
  useLibraryStore.setState({ activeAlbumId: id, currentFolderPath: 'Album: Fresh' });
  useProcessStore.setState({ copiedFilePaths: [P3, P1] });
  hooks().menus.handleMainLibraryContextMenu(event);
  await entry(shownMenu(), 'contextMenus.library.addCopiedToAlbum 2').onClick!();
  expect(imagesOf(id)).toEqual([P3, P1]);
  await undoLibraryChange();
  expect(imagesOf(id)).toEqual([]);
  await redoLibraryChange();
  expect(imagesOf(id)).toEqual([P3, P1]);
});

it('redo of a new album brings back the album with what it had, not a new one', async () => {
  await hooks().actions.handleCreateAlbumItem('Fresh', 'album');
  imagesOf('new Fresh')!.push(P3, P1);
  const calls = () => invoke.mock.calls.filter(([command]) => command === Invokes.AlbumCreate).length;
  await undoLibraryChange();
  expect(imagesOf('new Fresh')).toBeNull();
  await redoLibraryChange();
  expect(imagesOf('new Fresh')).toEqual([P3, P1]);
  expect(calls()).toBe(1);
});

it('puts photos removed from an album back in their old order', async () => {
  useLibraryStore.setState({ activeAlbumId: 'a', multiSelectedPaths: [P3, P1] });
  hooks().menus.handleThumbnailContextMenu(event, P1);
  await expectOneStep(() => entry(shownMenu(), 'contextMenus.thumbnail.removeFromAlbum 2').onClick!());
  expect(imagesOf('a')).toEqual([COPY]);
  imagesOf('a')!.push('/p/9.NEF');
  await undoLibraryChange();
  expect(imagesOf('a')).toEqual([P3, P1, COPY, '/p/9.NEF']);
  await redoLibraryChange();
  noteGonePhotos([P1]);
  await undoLibraryChange();
  expect(imagesOf('a')).toEqual([P3, COPY, '/p/9.NEF']);
  expect(lastMessage()).toContain('leftOut 1');
  await redoLibraryChange();
  expect(imagesOf('a')).toEqual([COPY, '/p/9.NEF']);
  expect(toast.error).not.toHaveBeenCalled();
});

it('undo of a move and an icon change of several albums skips one that is gone', async () => {
  select('a', 'b', 'smart');
  const icons = entry(albumMenu('b'), 'contextMenus.folders.changeIcon').submenu!;
  await icons.at(-1)!.onClick!();
  await vi.waitFor(() => expect(useLibraryHistory.getState().past).toHaveLength(1));
  await entry(entry(albumMenu('b'), 'contextMenus.albums.moveTo').submenu, 'Work').onClick!();
  await vi.waitFor(() => expect(useLibraryHistory.getState().past).toHaveLength(2));
  take('a');
  await undoLibraryChange();
  expect([parentOf('b'), parentOf('smart')]).toEqual([null, 'trips']);
  await undoLibraryChange();
  expect(['b', 'smart'].map((id) => findAlbumItem(tree, id)?.icon)).toEqual([null, 'star']);
  expect(toast.error).not.toHaveBeenCalled();
});

it('undo of a move puts an album whose group is gone at the top level', async () => {
  await entry(entry(albumMenu('a'), 'contextMenus.albums.moveTo').submenu, 'Work').onClick!();
  await vi.waitFor(() => expect(useLibraryHistory.getState().past).toHaveLength(1));
  take('trips');
  await undoLibraryChange();
  expect(parentOf('a')).toBeNull();
});

it.each([
  ['one album', [], 'smart', ['smart']],
  ['several albums', ['a', 'b', 'old-smart'], 'b', ['a', 'b', 'old-smart']],
])('moves %s to a group and back', async (_, selection, clicked, moved) => {
  select(...selection);
  const move = entry(albumMenu(clicked), 'contextMenus.albums.moveTo');
  await expectOneStep(() => entry(move.submenu, 'Work').onClick!());
  expect(moved.map(parentOf)).toEqual(moved.map(() => 'work'));
});

it('does not offer a selected group as the place to move to', () => {
  select('trips', 'b');
  const { submenu } = entry(albumMenu('b'), 'contextMenus.albums.moveTo');
  expect(submenu!.map(({ label }) => label).filter(Boolean)).toEqual(['contextMenus.albums.alreadyAtRoot', 'Work']);
});

it('changes the icon of several albums in one step', async () => {
  select('a', 'old-smart', 'c');
  const icons = entry(albumMenu('a'), 'contextMenus.folders.changeIcon').submenu!;
  await expectOneStep(() => icons.at(-1)!.onClick!());
  const icon = findAlbumItem(tree, 'c')?.icon;
  expect(icon).toBeTruthy();
  expect(['a', 'old-smart'].map((id) => findAlbumItem(tree, id)?.icon)).toEqual([icon, icon]);
});

it.each(['a', 'smart', 'old-smart', 'trips'])('renames %s and back', async (id) => {
  entry(albumMenu(id), `contextMenus.albums.${id === 'trips' ? 'renameGroup' : 'renameAlbum'}`).onClick!();
  await expectOneStep(() => hooks().actions.handleRenameAlbumItem('Zebras'));
  expect(findAlbumItem(tree, id)?.name).toBe('Zebras');
});

it.each([
  ['a', 'album', 'trips'],
  ['work', 'group', 'work'],
  [null, 'album', null],
] as const)('creates an item from the menu of %s and takes it back', async (target, type, parent) => {
  useUIStore.setState({ albumActionTarget: target });
  await expectOneStep(() => hooks().actions.handleCreateAlbumItem('Fresh', type));
  expect(parentOf('new Fresh')).toBe(parent);
});

it('reports a failed delete and records no step', async () => {
  mockCommand(Invokes.AlbumDelete, () => {
    throw 'disk full';
  });
  select('a', 'b');
  await confirmDelete(albumMenu('a'), 'library.navigator.menu.deleteItems 2');
  expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedDelete');
  expect(useLibraryHistory.getState().past).toEqual([]);
  expect(useNavigatorStore.getState().selectedAlbumIds).toEqual(['a', 'b']);
});

it('reports a move to a group that is gone', async () => {
  const move = entry(albumMenu('b'), 'contextMenus.albums.moveTo');
  take('work');
  await entry(move.submenu, 'Work').onClick!();
  await vi.waitFor(() => expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedMoveInvalid'));
  expect(useLibraryHistory.getState().past).toEqual([]);
});

it('adds a folder outside the library to it, with undo, and searches only library folders for duplicates', async () => {
  const saved: string[][] = [];
  useSettingsStore.setState({
    appSettings: { rootFolders: ['/library'] } as AppSettings,
    handleSettingsChange: async (settings: AppSettings) => {
      saved.push(settings.rootFolders ?? []);
      useSettingsStore.setState({ appSettings: settings });
    },
  });
  useLibraryStore.setState({ rootPaths: ['/library'] });
  useNavigatorStore.setState({ roots: [{ path: '/library', name: 'library', state: 'online' } as LibraryRootInfo] });
  const labels = (path: string) => {
    hooks().menus.handleFolderTreeContextMenu(event, path);
    return shownMenu().map(({ label }) => label);
  };
  const [add, find] = ['library.navigator.menu.addToLibrary', 'library.duplicates.menu.find'];
  expect(labels('/library/2026')).toContain(find);
  expect(labels('/library/2026')).not.toContain(add);
  mockCommand(Invokes.DuplicatesFind, () => []);
  entry(shownMenu(), find).onClick!();
  expect(invoke).toHaveBeenCalledWith(Invokes.DuplicatesFind, {
    scope: { folder: '/library/2026', recursive: true },
  });
  expect(labels('/elsewhere')).not.toContain(find);
  entry(shownMenu(), add).onClick!();
  await vi.waitFor(() => expect(useLibraryHistory.getState().past).toHaveLength(1));
  const nodes = ['/library', '/elsewhere'].map((path) => ({ path, name: path, children: [], isDir: true }));
  useLibraryStore.setState({ folderTrees: nodes as unknown as FolderNode[] });
  await undoLibraryChange();
  expect(useLibraryStore.getState().folderTrees.map(({ path }) => path)).toEqual(['/library']);
  expect(saved).toEqual([['/library', '/elsewhere'], ['/library']]);
});
