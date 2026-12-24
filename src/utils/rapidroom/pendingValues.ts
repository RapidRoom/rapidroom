import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import { JobKind, useProcessStore } from '../../store/useProcessStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import { EditedStatus, FlagStatus, type FilterCriteria, type ImageFile, type SortCriteria } from '../../types/library';
import { LibraryViewMode } from '../../types/settings';

// #632: a slow folder lists its photos first and marks those whose rating, flag, label and
// keywords were not read yet as `is_pending`. This module reads them, and holds back every action
// that starts from those values until they are there.

const CHUNK = 64;
const ALBUM_PREFIX = 'Album: ';
const VALUES = ['flag', 'label', 'tags', 'keywords', 'from_ai', 'is_edited', 'stack', 'is_pending'] as const;

export const usePendingValues = create<{ reading: boolean }>(() => ({ reading: false }));

interface Waiter {
  paths: string[];
  done: (read: boolean) => void;
}

const waiters: Waiter[] = [];
// Photos that did not answer; asked again when the folder is opened again or an action needs them.
const unreadable = new Set<string>();
let actions: Promise<void> | null = null;
let isActing = false;

const pendingPaths = (paths?: string[]) => {
  const wanted = paths && new Set(paths);
  return useLibraryStore
    .getState()
    .imageList.filter((image) => image.is_pending && (!wanted || wanted.has(image.path)))
    .map((image) => image.path);
};

const settleWaiters = (finished: boolean) => {
  const images = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  for (const waiter of [...waiters]) {
    const isOpen = waiter.paths.some((path) => images.get(path)?.is_pending && !unreadable.has(path));
    if (isOpen && !finished) continue;
    waiters.splice(waiters.indexOf(waiter), 1);
    waiter.done(
      waiter.paths.every((path) => {
        const image = images.get(path);
        return !!image && !image.is_pending;
      }),
    );
  }
};

const store = (asked: Map<string, ImageFile>, askedRatings: Record<string, number>, read: Map<string, ImageFile>) =>
  useLibraryStore.getState().setLibrary((state) => {
    const imageRatings = { ...state.imageRatings };
    const imageList = state.imageList.map((image) => {
      const values = read.get(image.path);
      const before = asked.get(image.path);
      // Changed while the files were read, for example by a paste: read again.
      if (!values || !before || VALUES.some((key) => image[key] !== before[key])) return image;
      if (state.imageRatings[image.path] !== askedRatings[image.path]) return image;
      const { is_pending: _, group_id: __, exif: ___, ...rest } = values;
      if (values.rating) imageRatings[image.path] = values.rating;
      else delete imageRatings[image.path];
      return { ...image, ...rest, is_pending: undefined };
    });
    return { imageList, imageRatings };
  });

const readChunk = async (chunk: string[], isLast: boolean) => {
  const { imageList, imageRatings, currentFolderPath } = useLibraryStore.getState();
  const wanted = new Set(chunk);
  const asked = new Map(imageList.filter((image) => wanted.has(image.path)).map((image) => [image.path, image]));
  const complete =
    isLast && currentFolderPath && !currentFolderPath.startsWith(ALBUM_PREFIX)
      ? {
          path: currentFolderPath,
          recursive: useSettingsStore.getState().appSettings?.libraryViewMode === LibraryViewMode.Recursive,
        }
      : null;
  const files = await invoke<ImageFile[]>(Invokes.ReadPendingValues, { paths: chunk, complete }).catch((err) => {
    console.error('Failed to read ratings and keywords:', err);
    return [];
  });
  const read = new Map(files.map((file) => [file.path, file]));
  chunk.filter((path) => !read.has(path)).forEach((path) => unreadable.add(path));
  store(asked, imageRatings, read);
};

const readPending = async () => {
  if (usePendingValues.getState().reading) return;
  usePendingValues.setState({ reading: true });
  let jobId: string | null = null;
  let done = 0;
  try {
    for (;;) {
      settleWaiters(false);
      const open = pendingPaths().filter((path) => !unreadable.has(path));
      if (open.length === 0) break;
      const urgent = new Set(waiters.flatMap((waiter) => waiter.paths));
      const first = open.filter((path) => urgent.has(path));
      const chunk = (first.length > 0 ? first : open).slice(0, CHUNK);
      const { startJob, updateJob } = useProcessStore.getState();
      const progress = { current: done, total: done + open.length };
      if (jobId) updateJob(jobId, { progress });
      else if (open.length > CHUNK) jobId = startJob(JobKind.LibraryScan, { stage: 'photos', progress });
      await readChunk(chunk, open.length === chunk.length);
      done += chunk.length;
    }
  } finally {
    if (jobId) useProcessStore.getState().removeJob(jobId);
    usePendingValues.setState({ reading: false });
    settleWaiters(true);
  }
};

const refuse = () => {
  toast.warning(i18n.t('library.pendingValues.notRead'));
};

/** Whether the values of `paths` are known, once they were read. Tells the user if they are not. */
export const valuesRead = async (paths: string[]): Promise<boolean> => {
  const open = pendingPaths(paths);
  if (open.length === 0) return true;
  open.forEach((path) => unreadable.delete(path));
  const read = new Promise<boolean>((done) => waiters.push({ paths: open, done }));
  void readPending();
  if (await read) return true;
  refuse();
  return false;
};

/**
 * Runs `action` after the values of `paths` (all photos without it) were read, in the order the
 * user asked. False if there is nothing to wait for: the caller goes on right away.
 */
export const runWhenRead = (paths: string[] | undefined, action: () => void): boolean => {
  if (isActing || (!actions && pendingPaths(paths).length === 0)) return false;
  const next = (actions ?? Promise.resolve()).then(async () => {
    if (!(await valuesRead(paths ?? pendingPaths()))) return;
    isActing = true;
    try {
      action();
    } finally {
      isActing = false;
    }
  });
  const tail = next
    .catch((err) => console.error('Failed to run a waiting library action:', err))
    .finally(() => {
      if (actions === tail) actions = null;
    });
  actions = tail;
  return true;
};

/** Undo waits for the actions above, which are not in the history yet. */
export const waitingActions = () => actions;

/** For actions on the whole folder, such as deleting rejected photos. */
export const guardPendingValues = () => {
  if (pendingPaths().length === 0) return true;
  unreadable.clear();
  void readPending();
  refuse();
  return false;
};

/** Whether the shown photos depend on values; a pending photo is then left out until it is read. */
export const filtersByValues = (filter: FilterCriteria | undefined, pills: string[]) =>
  pills.length > 0 ||
  (!!filter &&
    (filter.rating !== 0 ||
      filter.colors.length > 0 ||
      (filter.editedStatus ?? EditedStatus.All) !== EditedStatus.All ||
      (filter.flagStatus ?? FlagStatus.All) !== FlagStatus.All));

/** Sorting by values that still arrive would move the grid with every chunk. */
export const settledSort = (sort: SortCriteria, reading: boolean): SortCriteria =>
  reading && (sort.key === 'rating' || sort.key === 'edited') ? { ...sort, key: 'name' } : sort;

useLibraryStore.subscribe((state, previous) => {
  // Also when the same folder is loaded again.
  if (state.currentFolderPath !== previous.currentFolderPath || (state.isViewLoading && !previous.isViewLoading))
    unreadable.clear();
  // A share that hangs must not hold back what is done in the next folder.
  if (state.currentFolderPath !== previous.currentFolderPath) settleWaiters(true);
  if (state.imageList === previous.imageList || usePendingValues.getState().reading) return;
  if (state.imageList.some((image) => image.is_pending && !unreadable.has(image.path))) void readPending();
});
