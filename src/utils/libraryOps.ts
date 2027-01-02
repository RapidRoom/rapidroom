import i18n from 'i18next';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
import { KeywordFlags, KeywordNode, LibraryRootInfo as LibraryRoot } from '../types/organize';
import { AlbumItem, FolderNode, ImageFile, ImageFlag } from '../types/library';
import { findAlbum, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { JobKind, useProcessStore } from '../store/useProcessStore';
import { photoEditorImage } from '../store/videoIntegration';
import {
  followProjectCopy,
  followProjectDelete,
  followProjectMove,
  followProjectRename,
} from '../store/videoIntegration';
import type { MoveOutcome } from '../store/useVideoStore';
import {
  QUICK_ALBUM_ID,
  albumParentId,
  findAlbumItem,
  findKeyword,
  isAlbumInside,
  keywordChip,
  keywordParentId,
  loadAlbums,
  loadCounts,
  useNavigatorStore,
} from '../store/useNavigatorStore';
import { loadKeywordTree, useOrganizeStore } from '../store/useOrganizeStore';
import { transferFiles } from '../hooks/useFileOperations';
import { refreshLibrarySearch } from '../hooks/useSortedLibrary';
import { trashOrAskPermanent, type DeleteOutcome } from './permanentDelete';
import { showTransferSummary, type TransferSummary } from './fileTransfers';
import { putPathsBackInAlbum, refreshAlbumTree, removePathsFromAlbum } from './albums';
import { writeKeywords } from '../hooks/useLibraryActions';
import { findImage } from './imageFlags';
import { expandShownGroups, shownPhotos } from './groupingMode';
import { hasKeyword, KeywordPath, keywordsOf } from './keywords';
import { goneFrom, noteGonePhotos, noteNewPhotos, photosLeft, relocateGonePhotos, waitForMove } from './filterExitUndo';
import { coversPhotos, holdEditorSaves, isAtOrIn } from './editorAutosave';
import { keywordsWrittenInTime, noteLibraryMetadataSaved, trackSentValues } from './libraryMetadataWrites';
import { saveGroups, savedPhotosStep, withoutUnsaved, type UnsavedPhoto } from './rapidroom/unsavedPhotos';
import {
  forgetLibraryChanges,
  forgetUndoneChanges,
  type LibraryChange,
  NOTHING_STEPPED,
  offerLibraryUndo,
  recordLibraryChange,
  showGoneToast,
  whileUndoWaits,
} from './libraryUndo';
import { errorText } from './errors';
import { nameList } from './rapidroom/nameList';
import { followInSetsAndAlbums, keywordMoves } from './rapidroom/keywordFollow';
import { moveWithEdits } from './rapidroom/moveWithEdits';
import {
  askedAt,
  holdRatings,
  inValueOrder,
  readAfterRenames,
  unreadPaths,
  valuesRead,
  type ValueEdit,
} from './rapidroom/pendingValues';
import { noteFailedTransfer } from './rapidroom/unfinishedFiles';

export const reportLibraryError = (err: unknown) => {
  console.error(err);
  toast.error(i18n.t('library.navigator.failed', { err: errorText(err) }));
};

interface UndoableOptions {
  /** When the user asked for it. */
  at?: number;
  record?: boolean;
  message?: string | (() => string);
  movesFiles?: boolean;
  passesOn?: boolean | (() => boolean);
  countGone?: LibraryChange['countGone'];
  onError?: (err: unknown) => unknown;
  /** Runs once the step is recorded, and after each undo and redo: a slow folder takes seconds. */
  refresh?: () => Promise<unknown>;
}

export const undoable = async (
  label: string | (() => string),
  apply: () => Promise<unknown>,
  revert: () => Promise<unknown>,
  {
    at = askedAt(),
    record = true,
    message,
    movesFiles,
    passesOn,
    countGone,
    onError = reportLibraryError,
    refresh,
  }: UndoableOptions = {},
) => {
  const refreshed = (step: () => Promise<unknown>) => async () => {
    const outcome = await step();
    await refresh?.();
    return outcome;
  };
  try {
    const outcome = await apply();
    if (outcome === false) return false;
    if (!record) return true;
    const textOf = (text: string | (() => string)) => (typeof text === 'string' ? text : text());
    const name = textOf(label);
    if (outcome === NOTHING_STEPPED) {
      showGoneToast({ label: name });
      return false;
    }
    const change = {
      label: name,
      movesFiles,
      get passesOn() {
        return typeof passesOn === 'function' ? passesOn() : passesOn;
      },
      countGone,
      undo: refreshed(revert),
      redo: refreshed(apply),
    };
    recordLibraryChange(change, at);
    if (message) offerLibraryUndo(change, textOf(message));
    await refresh?.();
    return true;
  } catch (err) {
    await onError(err);
    return false;
  }
};

const normalizePath = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

export const samePath = (a: string, b: string) => normalizePath(a) === normalizePath(b);

export const isPathWithin = (path: string, folder: string) => {
  const normalized = normalizePath(path);
  const base = normalizePath(folder);
  return normalized === base || normalized.startsWith(`${base}/`);
};

export const rootContaining = (roots: LibraryRoot[], path: string) =>
  roots
    .filter((root) => isPathWithin(path, root.path))
    .reduce<LibraryRoot | null>(
      (deepest, root) => (!deepest || root.path.length > deepest.path.length ? root : deepest),
      null,
    );

export const baseName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

export const parentFolder = (path: string) => {
  const trimmed = path.replace(/[\\/]+$/, '');
  const index = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  if (index < 0) return trimmed;
  // `/` and `D:\` keep their separator: `D:` alone is the drive's current folder.
  const isRoot = index === 0 || /^[a-z]:$/i.test(trimmed.slice(0, index));
  return trimmed.slice(0, isRoot ? index + 1 : index);
};

const joinPath = (folder: string, name: string) =>
  `${folder.replace(/[\\/]+$/, '')}${folder.includes('\\') ? '\\' : '/'}${name}`;

const relocatedPath = (path: string, from: string, to: string) =>
  isPathWithin(path, from) ? to + path.slice(from.replace(/[\\/]+$/, '').length) : path;

const refreshOpenList = () => useUIStore.getState().libraryRefreshHandler?.();

const refreshAlbums = async (affectedId?: string) => {
  await Promise.all([loadAlbums(), loadCounts()]);
  if (affectedId && useLibraryStore.getState().activeAlbumId === affectedId) await refreshOpenList();
};

const albumName = (id: string) =>
  id === QUICK_ALBUM_ID
    ? i18n.t('library.navigator.views.quick')
    : (findAlbumItem(useLibraryStore.getState().albumTree, id)?.name ?? '');

export const addToAlbum = async (albumId: string, paths: string[], notify = false) => {
  const members = new Set((findAlbum(useLibraryStore.getState().albumTree, albumId)?.images ?? []).map(normalizePath));
  const added = [...new Set(paths)].filter((path) => !members.has(normalizePath(path)));
  const name = albumName(albumId);
  if (added.length === 0) {
    if (notify && paths.length > 0)
      toast.info(i18n.t('library.navigator.alreadyInAlbum', { name }), { toastId: 'already-in-album' });
    return;
  }
  await undoable(
    i18n.t('library.navigator.actions.addToAlbum', { count: added.length, name }),
    () => invoke(Invokes.AddToAlbum, { albumId, paths: added }).then(() => refreshAlbums(albumId)),
    () => invoke(Invokes.AlbumRemove, { albumId, paths: added }).then(() => refreshAlbums(albumId)),
    { message: notify ? i18n.t('library.navigator.undo.addedToAlbum', { count: added.length, name }) : undefined },
  );
};

export const removeFromAlbum = async (albumId: string, paths: string[]) => {
  const album = findAlbum(useLibraryStore.getState().albumTree, albumId);
  const members = album && album.kind !== 'smart' ? new Set(album.images.map(normalizePath)) : null;
  const removed = [...new Set(paths)].filter((path) => !members || members.has(normalizePath(path)));
  if (removed.length === 0) return;
  await undoable(
    i18n.t('library.navigator.actions.removeFromAlbum', { count: removed.length, name: albumName(albumId) }),
    () => invoke(Invokes.AlbumRemove, { albumId, paths: removed }).then(() => refreshAlbums(albumId)),
    () => invoke(Invokes.AddToAlbum, { albumId, paths: removed }).then(() => refreshAlbums(albumId)),
  );
};

interface RemovedAlbum {
  parent: string | null;
  item: AlbumItem;
}

const imagesIn = (item: AlbumItem): string[] =>
  item.type === 'group' ? item.children.flatMap(imagesIn) : item.type === 'album' ? item.images : [];

const withImages = (item: AlbumItem, left: Set<string>): AlbumItem => {
  if (item.type === 'group') return { ...item, children: item.children.map((child) => withImages(child, left)) };
  return item.type === 'album' ? { ...item, images: item.images.filter((path) => left.has(path)) } : item;
};

/** A virtual copy is gone with its own edit file, even if the photo is there. */
const filesOf = (path: string) => {
  const [photo, copy] = path.split('?vc=');
  return copy === undefined ? [photo] : [photo, `${photo}.${copy}.rrdata`];
};

/**
 * Those of `paths` that are not known to be gone. A photo that the app deleted can have come back under
 * its name, and a drive that is off proves nothing.
 */
const photosThere = async (paths: string[]) => {
  const left = new Set(await photosLeft(paths));
  const gone = paths.filter((path) => !left.has(path));
  if (gone.length === 0) return left;
  const files = [...new Set(gone.flatMap(filesOf))];
  const missing = new Set(files);
  const found = await invoke<string[]>(Invokes.VideoExistingFiles, { paths: files }).catch(() => []);
  found.forEach((file) => missing.delete(file));
  for (const folder of new Set([...missing].map(parentFolder))) {
    const inFolder = [...missing].filter((file) => parentFolder(file) === folder);
    if (!(await invoke<boolean>('are_gone_from', { folder, paths: inFolder }).catch(() => false)))
      inFolder.forEach((file) => missing.delete(file));
  }
  gone.filter((path) => !filesOf(path).some((file) => missing.has(file))).forEach((path) => left.add(path));
  return left;
};

/** Leaves out the photos that were deleted since, and returns how many. */
const restoreAlbums = async (removed: RemovedAlbum[]) => {
  const images = [...new Set(removed.flatMap(({ item }) => imagesIn(item)))];
  const left = await photosThere(images);
  await invoke(Invokes.AlbumRestore, {
    items: removed.map(({ parent, item }) => ({ parent, item: withImages(item, left) })),
  });
  return images.filter((path) => !left.has(path)).length;
};

/** Takes photos out of an album of the user. Undo puts them back in their old order. */
export const takeFromAlbum = async (albumId: string, paths: string[]) => {
  let taken = paths;
  let before: string[] = [];
  let leftOut = 0;
  await undoable(
    i18n.t('library.navigator.actions.removeFromAlbum', { count: paths.length, name: albumName(albumId) }),
    async () => {
      before = await removePathsFromAlbum(albumId, taken);
      leftOut = 0;
    },
    async () => {
      const left = await photosThere(taken);
      await putPathsBackInAlbum(albumId, before, (path) => left.has(path));
      leftOut = taken.length - left.size;
      taken = [...left];
      await refreshAlbums(albumId);
    },
    {
      countGone: async () => leftOut,
      onError: (err) => toast.error(i18n.t('contextMenus.toasts.failedRemoveImages', { err })),
      refresh: refreshAlbums,
    },
  );
};

const isGroupGone = async (id: string | null) =>
  id !== null && findAlbumItem(await refreshAlbumTree(), id)?.type !== 'group';

export const createAlbum = async (
  parent: string | null,
  name: string,
  kind: 'album' | 'group' | 'smart',
  rule?: string,
) => {
  let id: string | null = null;
  let removed: RemovedAlbum[] | null = null;
  let leftOut = 0;
  await undoable(
    i18n.t('library.navigator.actions.create', { name }),
    async () => {
      if (removed) leftOut = await restoreAlbums(removed);
      else id = await invoke<string>(Invokes.AlbumCreate, { parent, name, kind, rule });
    },
    async () => {
      removed = await invoke<RemovedAlbum[]>(Invokes.AlbumDelete, { ids: [id] });
      leftOut = 0;
    },
    {
      countGone: async () => leftOut,
      onError: async (err) => {
        if (await isGroupGone(parent))
          toast.error('Failed to create: The target group was removed. Choose another location and retry.');
        else reportLibraryError(err);
      },
      refresh: refreshAlbums,
    },
  );
  return id;
};

const updateAlbum = (id: string, patch: Record<string, unknown>) =>
  invoke(Invokes.AlbumUpdate, { id, patch }).then(() => refreshAlbums('rule' in patch ? id : undefined));

export const editSmartAlbum = async (id: string, name: string, rule: string) => {
  const album = findAlbum(useLibraryStore.getState().albumTree, id);
  if (!album) return false;
  const previous = { name: album.name, rule: album.rule ?? '' };
  if (previous.name === name && previous.rule === rule) return true;
  return undoable(
    i18n.t('library.navigator.actions.edit', { name: previous.name }),
    () => updateAlbum(id, { name, rule }),
    () => updateAlbum(id, previous),
  );
};

const patchAlbum = (id: string, patch: Record<string, unknown>) => invoke(Invokes.AlbumUpdate, { id, patch });

type AlbumChange = { id: string; patch: { icon?: string | null; parent?: string | null } };

/** Skips albums that are gone, so that the others still change. */
const patchAlbums = async (changes: AlbumChange[]) => {
  const tree = await refreshAlbumTree();
  const found = changes.filter(({ id }) => findAlbumItem(tree, id));
  for (const { id, patch } of found.length > 0 ? found : changes) await patchAlbum(id, patch);
};

export const renameAlbum = async (id: string, name: string) => {
  const previous = findAlbumItem(useLibraryStore.getState().albumTree, id)?.name;
  if (previous === undefined || previous === name) return;
  await undoable(
    i18n.t('library.navigator.actions.rename', { name: previous }),
    () => patchAlbum(id, { name }),
    () => patchAlbum(id, { name: previous }),
    { refresh: refreshAlbums },
  );
};

export const setAlbumIcon = async (ids: string[], icon: string | undefined) => {
  const tree = useLibraryStore.getState().albumTree;
  const items = ids
    .map((id) => findAlbumItem(tree, id))
    .filter((item) => item !== null)
    .filter((item) => (item.icon ?? null) !== (icon ?? null));
  if (items.length === 0) return;
  await undoable(
    i18n.t('library.navigator.actions.changeIcon', { name: nameList(items.map((item) => item.name)) }),
    () => patchAlbums(items.map(({ id }) => ({ id, patch: { icon: icon ?? null } }))),
    () => patchAlbums(items.map((item) => ({ id: item.id, patch: { icon: item.icon ?? null } }))),
    {
      onError: (err) => toast.error(i18n.t('contextMenus.toasts.failedChangeIcon', { err })),
      refresh: refreshAlbums,
    },
  );
};

export const moveAlbums = async (ids: string[], parent: string | null) => {
  const tree = useLibraryStore.getState().albumTree;
  const moves = ids
    .map((id) => ({ id, from: albumParentId(tree, id), name: findAlbumItem(tree, id)?.name ?? '' }))
    .filter(
      ({ id, from }) =>
        from !== undefined && from !== parent && id !== parent && !(parent && isAlbumInside(tree, parent, id)),
    );
  if (moves.length === 0) return;
  await undoable(
    i18n.t('library.navigator.actions.move', { name: nameList(moves.map((move) => move.name)) }),
    () => patchAlbums(moves.map(({ id }) => ({ id, patch: { parent } }))),
    async () => {
      const now = await refreshAlbumTree();
      // A group that is gone is the top level, as for an undone delete.
      const target = (group: string | null | undefined) => (group && findAlbumItem(now, group) ? group : null);
      await patchAlbums(moves.map(({ id, from }) => ({ id, patch: { parent: target(from) } })));
    },
    {
      onError: async (err) =>
        toast.error(
          (await isGroupGone(parent))
            ? i18n.t('contextMenus.toasts.failedMoveInvalid')
            : i18n.t('contextMenus.toasts.failedMoveError', { err }),
        ),
      refresh: refreshAlbums,
    },
  );
};

export const deleteAlbums = async (ids: string[]) => {
  const tree = useLibraryStore.getState().albumTree;
  const name = nameList(ids.map((id) => findAlbumItem(tree, id)?.name ?? ''));
  let removed: RemovedAlbum[] = [];
  let leftOut = 0;
  const isDeleted = await undoable(
    i18n.t('library.navigator.actions.delete', { name }),
    async () => {
      removed = await invoke<RemovedAlbum[]>(Invokes.AlbumDelete, { ids });
      leftOut = 0;
      return removed.length > 0;
    },
    async () => {
      leftOut = await restoreAlbums(removed);
    },
    {
      countGone: async () => leftOut,
      message: i18n.t('library.navigator.undo.deleted', { name }),
      onError: (err) => toast.error(i18n.t('contextMenus.toasts.failedDelete', { err })),
      refresh: refreshAlbums,
    },
  );
  if (!isDeleted) return;
  useNavigatorStore.setState((state) => ({
    selectedAlbumIds: state.selectedAlbumIds.filter((id) => !ids.includes(id)),
  }));
};

export const setTargetAlbum = (id: string) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (appSettings) handleSettingsChange({ ...appSettings, targetAlbumId: id === QUICK_ALBUM_ID ? null : id });
};

const refreshKeywordData = async () => {
  await loadKeywordTree();
  refreshLibrarySearch();
};

export const assignKeyword = (paths: string[], keyword: KeywordPath, at = askedAt()) =>
  inValueOrder(at, (edit) => assignKeywordInTurn(paths, keyword, edit));

const assignKeywordInTurn = async (paths: string[], keyword: KeywordPath, edit: ValueEdit) => {
  const expanded = expandShownGroups(useLibraryStore.getState().imageList, paths);
  const known = await readAfterRenames(expanded, edit);
  if (!known) return false;
  const targets = known.paths.filter((path) => !hasKeyword(keywordsOf(known.images.get(path)), keyword));
  if (targets.length === 0) return;
  return undoable(
    i18n.t('library.navigator.actions.assignKeyword', { count: targets.length, name: keyword[keyword.length - 1] }),
    () => writeKeywords(targets, { add: [keyword] }),
    () => writeKeywords(targets, { remove: [keyword] }),
    { at: edit.at, passesOn: true, countGone: goneFrom(() => targets) },
  );
};

const keywordTree = () => useOrganizeStore.getState().keywordTree;

/** Gives back what undoes it in the keyword sets and smart albums, for steps whose undo is no second move. */
const followKeywordMove = async (keyword: KeywordNode | null, to: KeywordPath | null) => {
  if (!keyword) return async () => {};
  const moves = keywordMoves(keyword, to);
  const chips = new Map(moves.map(({ from, to }) => [keywordChip(from), to ? [keywordChip(to)] : []]));
  useLibraryStore.getState().setSearchCriteria((prev) => ({
    ...prev,
    tags: [...new Set(prev.tags.flatMap((tag) => chips.get(tag) ?? [tag]))],
  }));
  return followInSetsAndAlbums(moves).catch((err) => {
    reportLibraryError(err);
    return async () => {};
  });
};

const keywordCall = (command: Invokes, args: Record<string, unknown>) => invoke(command, args).then(refreshKeywordData);

export const createKeyword = async (parent: string | null, name: string) => {
  let id: string | null = null;
  await undoable(
    i18n.t('library.navigator.actions.create', { name }),
    async () => {
      const result = await invoke<{ id: string; created: boolean }>(Invokes.KeywordCreate, { parent, name });
      id = result.id;
      await refreshKeywordData();
      return result.created;
    },
    async () => {
      const keyword = id && findKeyword(await invoke<KeywordNode[]>(Invokes.KeywordTree), id);
      // Photos can have it from the assistant or AI tags, which are no steps: it must not leave them.
      if (keyword && (keyword.count > 0 || keyword.children.length > 0)) return false;
      await keywordCall(Invokes.KeywordDelete, { id });
    },
  );
};

export const renameKeyword = async (node: KeywordNode, name: string) => {
  if (name === node.name) return;
  let id = node.id;
  const rename = async (to: string) => {
    const renamed = findKeyword(keywordTree(), id);
    id = await invoke<string>(Invokes.KeywordRename, { id, name: to });
    await followKeywordMove(renamed, [...node.path.slice(0, -1), to]);
    await refreshKeywordData();
  };
  await undoable(
    i18n.t('library.navigator.actions.rename', { name: node.name }),
    () => rename(name),
    () => rename(node.name),
  );
};

export const moveKeyword = async (node: KeywordNode, parent: string | null) => {
  const from = keywordParentId(keywordTree(), node.id);
  const target = parent ? findKeywordIn(node, parent) : null;
  if (from === undefined || from === parent || node.id === parent || target) return;
  let id = node.id;
  const move = async (to: string | null) => {
    const moved = findKeyword(keywordTree(), id);
    const into = to ? findKeyword(keywordTree(), to) : null;
    id = await invoke<string>(Invokes.KeywordMove, { id, parent: to });
    await followKeywordMove(moved, [...(into?.path ?? []), node.name]);
    await refreshKeywordData();
  };
  await undoable(
    i18n.t('library.navigator.actions.move', { name: node.name }),
    () => move(parent),
    () => move(from),
  );
};

const findKeywordIn = (node: KeywordNode, id: string): KeywordNode | null => {
  for (const child of node.children) {
    if (child.id === id) return child;
    const found = findKeywordIn(child, id);
    if (found) return found;
  }
  return null;
};

export const mergeKeyword = (node: KeywordNode, into: KeywordNode) => {
  let merged: unknown = null;
  let unfollow = async () => {};
  return undoable(
    i18n.t('library.navigator.actions.merge', { name: node.name, target: into.name }),
    async () => {
      merged = await invoke(Invokes.KeywordMerge, { id: node.id, into: into.id });
      unfollow = await followKeywordMove(node, into.path);
      await refreshKeywordData();
    },
    () => keywordCall(Invokes.KeywordRestore, { deleted: merged }).then(unfollow),
    { message: i18n.t('library.navigator.undo.merged', { name: node.name, target: into.name }) },
  );
};

export const deleteKeyword = (node: KeywordNode) => {
  let deleted: unknown = null;
  let unfollow = async () => {};
  return undoable(
    i18n.t('library.navigator.actions.delete', { name: node.name }),
    async () => {
      deleted = await invoke(Invokes.KeywordDelete, { id: node.id });
      unfollow = await followKeywordMove(node, null);
      await refreshKeywordData();
    },
    () => keywordCall(Invokes.KeywordRestore, { deleted }).then(unfollow),
    { message: i18n.t('library.navigator.undo.deleted', { name: node.name }) },
  );
};

export const setKeywordSynonyms = (node: KeywordNode, synonyms: string[]) =>
  undoable(
    i18n.t('library.navigator.actions.edit', { name: node.name }),
    () => keywordCall(Invokes.KeywordSetSynonyms, { id: node.id, list: synonyms }),
    () => keywordCall(Invokes.KeywordSetSynonyms, { id: node.id, list: node.synonyms }),
  );

export const setKeywordFlags = (node: KeywordNode, flags: KeywordFlags) =>
  undoable(
    i18n.t('library.navigator.actions.edit', { name: node.name }),
    () => keywordCall(Invokes.KeywordSetFlags, { id: node.id, flags }),
    () => keywordCall(Invokes.KeywordSetFlags, { id: node.id, flags: node.flags }),
  );

const navigatorActions = () => useNavigatorStore.getState().actions;

export const refreshFolders = async () => {
  await navigatorActions()?.refreshTrees();
  await refreshOpenList();
};

const followFolderMove = async (from: string, to: string) => {
  relocateGonePhotos((path) =>
    isPathWithin(path, to) && !isPathWithin(path, from) ? null : relocatedPath(path, from, to),
  );
  const { currentFolderPath, expandedFolders, rootPaths, setLibrary } = useLibraryStore.getState();
  setLibrary({
    expandedFolders: new Set([...expandedFolders].map((path) => relocatedPath(path, from, to))),
    ...(currentFolderPath && !currentFolderPath.startsWith('Album: ')
      ? { currentFolderPath: relocatedPath(currentFolderPath, from, to) }
      : {}),
  });
  if (rootPaths.some((root) => isPathWithin(root, from)))
    await setLibraryFolders(rootPaths.map((root) => relocatedPath(root, from, to)));
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  const pins: string[] = appSettings?.pinnedFolders ?? [];
  if (appSettings && pins.some((pin) => isPathWithin(pin, from))) {
    await handleSettingsChange({
      ...appSettings,
      pinnedFolders: pins.map((pin) => relocatedPath(pin, from, to)).sort((a, b) => a.localeCompare(b)),
    });
  }
};

const findFolderNode = (nodes: FolderNode[], path: string): FolderNode | null => {
  for (const node of nodes) {
    if (samePath(node.path, path)) return node;
    if (isPathWithin(path, node.path)) {
      const found = findFolderNode(node.children ?? [], path);
      if (found) return found;
    }
  }
  return null;
};

/** Whether `path` is, or lies in, a folder the library shows as offline, opened or not. */
export const isOfflineFolder = (path: string) => {
  const { offlineFolder, folderTrees, pinnedFolderTrees } = useLibraryStore.getState();
  if (offlineFolder && isPathWithin(path, offlineFolder.path)) return true;
  const root = (useNavigatorStore.getState().roots ?? [])
    .filter((root) => isPathWithin(path, root.path))
    .reduce<LibraryRoot | null>((best, root) => (best && best.path.length >= root.path.length ? best : root), null);
  if (root && root.state !== 'online') return true;
  return [...folderTrees, ...pinnedFolderTrees].some((tree) => findFolderNode([tree], path)?.offline === true);
};

const mergeFolderChildren = (previous: FolderNode[] | undefined, fresh: FolderNode[]): FolderNode[] => {
  const known = new Map(previous?.map((node) => [node.path, node]));
  return fresh.map((child) => {
    const loaded = known.get(child.path)?.children;
    if (!loaded?.length) return child;
    return {
      ...child,
      children: child.children?.length ? mergeFolderChildren(loaded, child.children) : loaded,
    };
  });
};

const withFolderChildren = (node: FolderNode, path: string, children: FolderNode[]): FolderNode => {
  if (node.path === path) return { ...node, children: mergeFolderChildren(node.children, children) };
  if (!node.children?.length || !isPathWithin(path, node.path)) return node;
  return { ...node, children: node.children.map((child) => withFolderChildren(child, path, children)) };
};

export const loadFolderChildren = async (path: string) => {
  const showImageCounts = useSettingsStore.getState().appSettings?.enableFolderImageCounts ?? false;
  const children = await invoke<FolderNode[]>(Invokes.GetFolderChildren, {
    path,
    expandedFolders: [...useLibraryStore.getState().expandedFolders],
    showImageCounts,
  });
  useLibraryStore.getState().setLibrary((state) => ({
    folderTrees: state.folderTrees.map((tree) => withFolderChildren(tree, path, children)),
    pinnedFolderTrees: state.pinnedFolderTrees.map((tree) => withFolderChildren(tree, path, children)),
  }));
};

/** For an undo of a move with nothing left to move back. Older steps name the photos where they were. */
const endHistory = () => {
  forgetLibraryChanges();
  return NOTHING_STEPPED;
};

export const moveFolder = async (source: string, destination: string) => {
  const target = joinPath(destination, baseName(source));
  const { folderTrees, pinnedFolderTrees } = useLibraryStore.getState();
  const destinationNode = findFolderNode([...folderTrees, ...pinnedFolderTrees], destination);
  if (
    isPathWithin(destination, source) ||
    samePath(parentFolder(source), destination) ||
    destinationNode?.children?.some((child) => samePath(child.path, target))
  ) {
    toast.error(i18n.t('library.navigator.cantMoveFolder', { name: baseName(source) }));
    return;
  }
  let moved = target;
  const relocate = async (from: string, into: string) => {
    let to = joinPath(into, baseName(from));
    const follow = followProjectRename([from], async () => {
      const move = () => invoke<string>(Invokes.MoveFolder, { path: from, destination: into });
      to = await waitForMove(moveWithEdits([from], move, (target) => ({ [from]: target })));
      return [to];
    });
    // From the start: it can first wait for stars that are being saved.
    await holdRatings(follow, coversPhotos([from]));
    await followFolderMove(from, to);
    return to;
  };
  await whileUndoWaits((at) =>
    undoable(
      i18n.t('library.navigator.actions.move', { name: baseName(source) }),
      async () => {
        moved = await relocate(source, destination);
      },
      () =>
        relocate(moved, parentFolder(source)).catch(async (err) => {
          if (!(await invoke<boolean>('are_gone_from', { folder: destination, paths: [moved] }))) throw err;
          reportLibraryError(err);
          return endHistory();
        }),
      { at, movesFiles: true, refresh: refreshFolders },
    ),
  );
};

export const renameFolder = async (path: string, name: string) => {
  if (name === baseName(path)) return;
  let current = path;
  const rename = async (newName: string) => {
    const from = current;
    const to = joinPath(parentFolder(from), newName);
    const follow = followProjectRename([from], async () => {
      const run = () => invoke(Invokes.RenameFolder, { path: from, newName });
      await waitForMove(moveWithEdits([from], run, () => ({ [from]: to })));
      return [to];
    });
    await holdRatings(follow, coversPhotos([from]));
    current = to;
    await followFolderMove(from, to);
    await refreshAlbumTree();
  };
  await whileUndoWaits((at) =>
    undoable(
      i18n.t('library.navigator.actions.rename', { name: baseName(path) }),
      () => rename(name),
      () =>
        rename(baseName(path)).catch(async (err) => {
          if (!(await invoke<boolean>('are_gone_from', { folder: parentFolder(current), paths: [current] }))) throw err;
          reportLibraryError(err);
          return endHistory();
        }),
      {
        at,
        movesFiles: true,
        onError: (err) => toast.error(`Failed to rename folder: ${errorText(err)}`),
        refresh: refreshFolders,
      },
    ),
  );
};

const reportTransferError = (key: 'failedCopy' | 'failedMove') => (err: unknown) => {
  console.error(err);
  toast.error(i18n.t(`contextMenus.toasts.${key}`, { err: errorText(err) }));
};

/** Tells what an undo of a copy left on the disk. Such a step is used up: a redo would copy it twice. */
const keptCopies = (changed: string[], refusedCount: number) => {
  if (changed.length > 0) toast.info(i18n.t('library.changedCopiesStay', { names: nameList(changed.map(baseName)) }));
  if (refusedCount > 0) toast.info(i18n.t('permanentDelete.kept', { count: refusedCount }));
  return changed.length + refusedCount > 0 ? NOTHING_STEPPED : true;
};

/** An edit or keywords given just before the undo are saved first: they keep their copy too. */
const deleteCopies = async (copies: string[], remove: () => Promise<unknown>, deleted: () => string[]) => {
  const release = await holdEditorSaves(photoEditorImage(), copies);
  let gone: string[] = [];
  try {
    await keywordsWrittenInTime();
    await followProjectDelete(copies, remove, deleted);
    gone = deleted();
  } finally {
    release((path) => (gone.some((copy) => isAtOrIn(path, copy)) ? null : path));
  }
};

interface CopyOptions {
  /** Photos that are already in `destination` are duplicated there instead of left out. */
  inPlace?: boolean;
  alwaysSummary?: boolean;
}

export const copyFilesInto = async (
  paths: string[],
  destination: string,
  { inPlace = false, alwaysSummary = false }: CopyOptions = {},
) => {
  const sources = [...new Set(paths.map((path) => path.split('?vc=')[0]))].filter(
    (path) => inPlace || !samePath(parentFolder(path), destination),
  );
  if (sources.length === 0) return;
  let created: string[] | null = null;
  const copy = async () => {
    const summary = (await transferFiles(JobKind.Copy, sources, destination)) as TransferSummary | never[];
    if (Array.isArray(summary)) return false;
    const before = created;
    if (summary.failed > 0 || summary.created.length === 0 || (alwaysSummary && !before))
      showTransferSummary(summary, 'copy');
    if (summary.created.length === 0) return false;
    created = summary.created;
    noteNewPhotos(created);
    if (before && before.join('\n') !== created.join('\n')) forgetUndoneChanges();
    return true;
  };
  await undoable(
    () => i18n.t('library.navigator.actions.copyFiles', { count: created?.length ?? 0, name: baseName(destination) }),
    copy,
    async () => {
      const copies = created ?? [];
      let changed: string[] = [];
      let refused: string[] = [];
      let refusedCount = 0;
      const undone = () => copies.filter((path) => !changed.includes(path) && !refused.includes(path));
      await deleteCopies(
        copies,
        async () => {
          const result = await trashOrAskPermanent(
            'files',
            async () => {
              const outcome = await invoke<DeleteOutcome & { changed: string[] }>('undo_copied_files', {
                paths: copies,
              });
              changed = outcome.changed;
              return outcome;
            },
            (outcome) =>
              invoke('delete_files_permanently', {
                files: outcome.notTrashed,
                requests: outcome.unfinishedRequests,
              }),
          );
          refused = result.unfinishedRequests;
          refusedCount = result.keptCount;
        },
        undone,
      );
      noteGonePhotos(undone());
      return keptCopies(changed, refusedCount);
    },
    { movesFiles: true, onError: reportTransferError('failedCopy'), refresh: refreshFolders },
  );
};

export const copyFolder = async (source: string, destination: string) => {
  let copied = '';
  await undoable(
    i18n.t('library.navigator.actions.copy', { name: baseName(source) }),
    async () => {
      copied = await useProcessStore
        .getState()
        .runJob(JobKind.Copy, { detail: destination }, () =>
          followProjectCopy([source], () => invoke<string>(Invokes.CopyFolder, { path: source, destination })),
        );
    },
    async () => {
      let isChanged = false;
      let refusedCount = 0;
      const remove = async (permanently: boolean) => {
        const outcome = await invoke<DeleteOutcome | null>('undo_copied_folder', { path: copied, permanently });
        isChanged = !outcome;
        return outcome ?? { trashed: 0, notTrashed: [], unfinishedRequests: [], trashError: null, network: false };
      };
      await deleteCopies(
        [copied],
        async () => {
          const result = await trashOrAskPermanent(
            'folder',
            () => remove(false),
            () => remove(true),
          );
          refusedCount = result.keptCount;
        },
        () => (isChanged || refusedCount > 0 ? [] : [copied]),
      );
      const { currentFolderPath, setLibrary } = useLibraryStore.getState();
      const isGone = !isChanged && refusedCount === 0;
      if (isGone && currentFolderPath && isPathWithin(currentFolderPath, copied))
        setLibrary({ currentFolderPath: destination });
      return keptCopies(isChanged ? [copied] : [], refusedCount);
    },
    { movesFiles: true, refresh: refreshFolders },
  );
};

const transferMove = async (paths: string[], destination: string) => {
  let outcome: MoveOutcome = { moved: {}, error: null };
  try {
    await transferFiles(JobKind.Move, paths, destination, (result) => {
      outcome = result;
    });
  } catch (err) {
    reportTransferError('failedMove')(err);
  }
  if (Object.keys(outcome.moved).length > 0) useLibraryStore.getState().setLibrary({ multiSelectedPaths: [] });
  return outcome;
};

/** For photos the target folder already held: they are copied back and stay there too. */
const undoMergedMoves = async (paths: string[], photos: unknown[]) => {
  const undo = () => invoke<MoveOutcome>('undo_merged_moves', { photos });
  const move = async () => {
    const outcome = await followProjectMove(paths, () => moveWithEdits(paths, undo, ({ moved }) => moved));
    if (outcome.error) noteFailedTransfer();
    return outcome;
  };
  const { moved, error } = await useProcessStore
    .getState()
    .runJob(JobKind.Move, { progress: { total: paths.length } }, move)
    .catch((err: unknown) => ({ moved: {}, error: err }));
  noteNewPhotos(Object.values(moved));
  await refreshAlbumTree();
  if (error) reportTransferError('failedMove')(error);
  return moved;
};

/** Moves photos back by their old path. `merged` has the backend's notes on photos that met themselves. */
export const sendBack = async (photos: Array<[original: string, current: string]>, merged: Record<string, unknown>) => {
  const byFolder = new Map<string, string[]>();
  const inBoth = photos.filter(([original]) => merged[original]);
  photos.forEach(([original, path]) => {
    if (merged[original]) return;
    const folder = parentFolder(original);
    const group = byFolder.get(folder);
    if (group) group.push(path);
    else byFolder.set(folder, [path]);
  });
  const back = new Set<string>();
  for (const [folder, group] of byFolder)
    Object.keys((await transferMove(group, folder)).moved).forEach((path) => back.add(path));
  if (inBoth.length > 0) {
    const [paths, notes] = [inBoth.map(([, path]) => path), inBoth.map(([original]) => merged[original])];
    Object.keys(await undoMergedMoves(paths, notes)).forEach((path) => back.add(path));
  }
  return back;
};

/** Returns the new path of every photo that was moved, also when the move stopped halfway. */
export const moveFiles = async (paths: string[], destination: string) => {
  let moves: Record<string, string> = {};
  let merged: Record<string, unknown> = {};
  const moveBack = async () => {
    const current = Object.values(moves);
    const found = new Set(await invoke<string[]>(Invokes.VideoExistingFiles, { paths: current }));
    const present = Object.entries(moves).filter(([, path]) => found.has(path) || found.size === 0);
    const back = await sendBack(present, merged);
    if (back.size === 0 && (await invoke<boolean>('are_gone_from', { folder: destination, paths: current })))
      return endHistory();
    if (back.size < present.length) {
      moves = Object.fromEntries(present.filter(([, path]) => !back.has(path)));
      if (back.size > 0) forgetUndoneChanges();
      return false;
    }
    // Older steps name the photos where they were; one that is gone can have been replaced there.
    if (present.length < current.length) forgetLibraryChanges();
    moves = Object.fromEntries(present);
    return true;
  };
  await whileUndoWaits((at, now) =>
    undoable(
      () =>
        i18n.t('library.navigator.actions.moveFiles', {
          count: Object.keys(moves).length,
          name: baseName(destination),
        }),
      async () => {
        const wanted = Object.keys(moves);
        const outcome = await transferMove(wanted.length > 0 ? wanted : paths.map(now), destination);
        const count = Object.keys(outcome.moved).length;
        if (count === 0) return false;
        if (count < wanted.length) forgetUndoneChanges();
        moves = outcome.moved;
        merged = outcome.merged ?? {};
        return true;
      },
      // From the press on: it first looks for the files.
      () => holdRatings(moveBack(), coversPhotos(Object.values(moves))),
      { at, movesFiles: true, refresh: refreshFolders },
    ),
  );
  return moves;
};

const setLibraryFolders = async (folders: string[]) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  useLibraryStore.getState().setLibrary({ rootPaths: folders });
  useNavigatorStore.setState((state) => ({
    roots: state.roots?.filter((root) => folders.some((folder) => samePath(folder, root.path))) ?? null,
  }));
  await handleSettingsChange({ ...appSettings, rootFolders: folders });
};

const libraryFolders = () => useSettingsStore.getState().appSettings?.rootFolders ?? [];

const dropLibraryFolder = async (path: string) => {
  await setLibraryFolders(libraryFolders().filter((folder) => !samePath(folder, path)));
  useLibraryStore.getState().setLibrary(({ folderTrees }) => ({
    folderTrees: folderTrees.filter((tree) => !samePath(tree.path, path)),
  }));
};

export const addFolderToLibrary = (path: string, record = true) =>
  undoable(
    i18n.t('library.navigator.actions.addFolder', { name: baseName(path) }),
    () => setLibraryFolders([...libraryFolders().filter((folder) => !samePath(folder, path)), path]),
    () => dropLibraryFolder(path),
    { record },
  );

export const adoptLibraryFolders = async (folders: string[]) => {
  const current = libraryFolders();
  const added = folders.filter(
    (folder) => !current.some((existing) => samePath(existing, folder) || isPathWithin(folder, existing)),
  );
  if (added.length > 0) await setLibraryFolders([...current, ...added]);
};

export const removeFolderFromLibrary = (root: LibraryRoot) =>
  undoable(
    i18n.t('library.navigator.actions.removeFolder', { name: root.name }),
    () => dropLibraryFolder(root.path),
    () => setLibraryFolders([...libraryFolders(), root.path]),
    { message: i18n.t('library.navigator.undo.removedFolder', { name: root.name }) },
  );

export const rescanFolder = (path: string) =>
  invoke(Invokes.LibraryRescan, { path })
    .then(() => navigatorActions()?.refreshTrees())
    .catch(reportLibraryError);

interface FlagWrite {
  paths: string[];
  flag: ImageFlag | null;
}

const flagWrites = (changes: Array<{ path: string; flag: ImageFlag | null }>): FlagWrite[] => {
  const groups = new Map<ImageFlag | null, string[]>();
  changes.forEach(({ path, flag }) => {
    const same = groups.get(flag);
    if (same) same.push(path);
    else groups.set(flag, [path]);
  });
  return [...groups].map(([flag, paths]) => ({ flag, paths }));
};

const writeFlags = async (wanted: FlagWrite[], failed: UnsavedPhoto[]) => {
  const left = new Set(await photosLeft(wanted.flatMap(({ paths }) => paths)));
  if (left.size === 0) return NOTHING_STEPPED;
  const saving = saveGroups(
    wanted
      .map(({ flag, paths }) => ({ flag, paths: paths.filter((path) => left.has(path)) }))
      .filter(({ paths }) => paths.length > 0),
    async ({ flag, paths }) => {
      const failed = (await invoke<UnsavedPhoto[]>(Invokes.SetFlagForPaths, { paths, flag })) ?? [];
      noteLibraryMetadataSaved({ paths: withoutUnsaved(paths, failed), values: { flag } });
      return failed;
    },
  );
  const { unsaved, isAnySaved } = await trackSentValues(saving, [...left]);
  failed.push(...unsaved);
  if (!isAnySaved) return false;
  const flags = new Map(wanted.flatMap(({ paths, flag }) => paths.map((path) => [path, flag] as const)));
  unsaved.forEach(({ path }) => flags.delete(path));
  useLibraryStore.getState().setLibrary((state) => ({
    imageList: state.imageList.map((image) =>
      flags.has(image.path) ? { ...image, flag: flags.get(image.path) ?? null } : image,
    ),
  }));
};

/** Both halves of a pair that is shown as one photo get the flag. The label counts such a pair once. */
export const setPhotoFlags = (
  wanted: Array<{ path: string; flag: ImageFlag | null }>,
  label: string | ((count: number) => string),
) => inValueOrder(askedAt(), (edit) => setPhotoFlagsInTurn(wanted, label, edit));

const setPhotoFlagsInTurn = async (
  wanted: Array<{ path: string; flag: ImageFlag | null }>,
  label: string | ((count: number) => string),
  edit: ValueEdit,
) => {
  const listed = (path: string) => findImage(useLibraryStore.getState().imageList, path);
  const files = expandShownGroups(
    useLibraryStore.getState().imageList,
    wanted.map(({ path }) => path),
  );
  const given = files.map(listed);
  const names = await valuesRead(files, true, edit);
  if (!names) return false;
  const unread = unreadPaths();
  // A move, or another folder, can have taken them out of the list.
  const images = new Map<string, ImageFile>();
  names.forEach((path, index) => {
    const image = listed(path) ?? (given[index] && { ...given[index], path });
    if (image) images.set(path, image);
  });
  const nameOf = new Map(files.map((path, index) => [path, names[index]]));
  const flags = new Map(wanted.map(({ path, flag }) => [nameOf.get(path)!, flag]));
  // Only now is it known which halves are edited or in a stack, and so shown as a photo of their own.
  const photos = shownPhotos([...images.values()], [...flags.keys()]).map((paths) =>
    paths
      .map((path) => ({ path, flag: (flags.has(path) ? flags.get(path) : flags.get(paths[0])) ?? null }))
      .filter(({ path }) => !unread.has(path)),
  );
  const changes = photos.flat();
  const before = changes.map(({ path }) => ({ path, flag: images.get(path)?.flag ?? null }));
  const step = savedPhotosStep(flagWrites(changes), flagWrites(before), writeFlags);
  const photoCount = () => {
    const saved = new Set(step.paths());
    return photos.filter((files) => files.some(({ path }) => saved.has(path))).length;
  };
  return undoable(typeof label === 'string' ? label : () => label(photoCount()), step.apply, step.revert, {
    at: edit.at,
    passesOn: true,
    countGone: goneFrom(step.paths),
  });
};
