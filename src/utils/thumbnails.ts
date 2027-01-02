import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';
import { ExifSortValues } from '../types/library';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { globalImageCache } from './ImageLRUCache';
import { invalidateListedExif, readFreshExif, readListedExif } from './rapidroom/listedExif';

/** See `requestThumbnails`. */
export type RequestThumbnails = (paths: string[]) => (() => void) | void;

interface CachedThumbnail {
  path: string;
  thumbnailPath: string;
  previewPath: string;
}

const generated = new Set<string>();
const pending = new Set<string>();
const exifRequested = new Set<string>();
const sortExifRequested = new Set<string>();
const retried = new Set<string>();
// #1092: on a slow drive the photos in view come first, and those that were scrolled past are left out.
/** How many parts of the window want each photo. */
const wantedBy = new Map<string, number>();
/** Asked for in the backend, and not there yet. */
const queued = new Set<string>();
const inView = new Map<object, string[]>();
const exifWaiting = new Set<string>();
let exifReadFor: number | null = null;
let requestGeneration = 0;
let flushFrame: number | null = null;

const EXIF_CHUNK_SIZE = 2000;
const EXIF_IN_VIEW = 64;

// While an offline folder is shown, the backend answers from the catalog and never opens the files.
const offlineArgs = () => (useLibraryStore.getState().offlineFolder ? { offline: true } : {});

/** The complete camera data. The Library keeps only `LISTED_EXIF_FIELDS` of it. */
export const readExif = (paths: string[]) =>
  readFreshExif(paths, () =>
    invoke<Record<string, Record<string, string>>>(Invokes.ReadExifForPaths, { paths, ...offlineArgs() }),
  );

export const readSortValues = async (paths: string[]) => {
  const offline = offlineArgs();
  const chunks: string[][] = [];
  for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) chunks.push(paths.slice(i, i + EXIF_CHUNK_SIZE));
  const values: Record<string, ExifSortValues> = {};
  await Promise.all(
    chunks.map((chunk) =>
      readFreshExif(chunk, async () => {
        const result = await invoke<ExifSortValues[]>(Invokes.ReadSortValues, { paths: chunk, ...offline });
        return Object.fromEntries(chunk.map((path, i) => [path, result[i]]));
      })
        .then((fresh) => Object.assign(values, fresh))
        .catch((err) => console.error('Failed to read sort values:', err)),
    ),
  );
  return values;
};

/** `again`: also those that are there already. They stay until the new ones come. */
export const loadSortValues = async (paths: string[], again = false) => {
  const { exifSortValues } = useLibraryStore.getState();
  const missing = again ? paths : paths.filter((path) => !exifSortValues[path] && !sortExifRequested.has(path));
  if (missing.length === 0) return;
  missing.forEach((path) => sortExifRequested.add(path));
  const generation = requestGeneration;
  const values = await readSortValues(missing);
  if (generation !== requestGeneration) return;
  useLibraryStore.getState().setLibrary((state) => ({ exifSortValues: { ...state.exifSortValues, ...values } }));
};

export const loadExif = async (paths: string[], again = false) => {
  const { exifByPath } = useLibraryStore.getState();
  const missing = again ? paths : paths.filter((path) => !exifByPath[path] && !exifRequested.has(path));
  missing.forEach((path) => exifRequested.add(path));
  const generation = requestGeneration;
  const offline = offlineArgs();
  for (let i = 0; i < missing.length; i += EXIF_CHUNK_SIZE) {
    try {
      const exif = await readListedExif(missing.slice(i, i + EXIF_CHUNK_SIZE), offline);
      if (generation !== requestGeneration) return;
      if (Object.keys(exif).length > 0) {
        useLibraryStore.getState().setLibrary((state) => ({ exifByPath: { ...state.exifByPath, ...exif } }));
      }
    } catch (err) {
      console.error('Failed to read EXIF:', err);
    }
  }
};

export const reloadExif = (paths: string[]) => {
  invalidateListedExif(paths);
  void loadExif(paths, true);
  void loadSortValues(paths, true);
};

const inViewOf = (paths: Set<string>) => [...inView.values()].flat().filter((path) => paths.has(path));
const viewFirst = (paths: Set<string>) => [...new Set([...inViewOf(paths), ...paths])];

const dropUnwanted = (waiting: Set<string>) =>
  [...waiting].filter((path) => !wantedBy.has(path)).forEach((path) => waiting.delete(path));

/** One request at a time: what is scrolled past meanwhile is not read, and what came into view goes first. */
const readWaitingExif = async () => {
  const generation = requestGeneration;
  if (exifReadFor === generation) return;
  exifReadFor = generation;
  while (exifWaiting.size > 0) {
    dropUnwanted(exifWaiting);
    const paths = viewFirst(exifWaiting).slice(0, EXIF_IN_VIEW);
    paths.forEach((path) => exifWaiting.delete(path));
    await loadExif(paths);
    if (generation !== requestGeneration) return;
  }
  exifReadFor = null;
};

const reorderQueue = async () => {
  const first = inViewOf(queued);
  const left = [...queued].filter((path) => !wantedBy.has(path));
  if (first.length === 0 && left.length === 0) return;
  left.forEach((path) => queued.delete(path));
  const generation = requestGeneration;
  const dropped = await invoke<string[]>(Invokes.ReorderThumbnailQueue, { first, left });
  if (generation !== requestGeneration || !dropped) return;
  for (const path of dropped) {
    queued.delete(path);
    // It came back meanwhile, and the queue may have lost the new request too.
    if (wantedBy.has(path) && !generated.has(path)) pending.add(path);
  }
  if (pending.size > 0) scheduleFlush();
};

const flushRequests = () => {
  flushFrame = null;
  dropUnwanted(pending);
  const paths = viewFirst(pending);
  pending.clear();
  const generation = requestGeneration;
  const asked =
    paths.length === 0
      ? Promise.resolve()
      : invoke('update_thumbnail_queue', { paths })
          .then(() => {
            if (generation !== requestGeneration) return;
            paths.filter((path) => !generated.has(path)).forEach((path) => queued.add(path));
          })
          .catch((err) => {
            console.error('Failed to update thumbnail queue:', err);
          });
  void asked
    .then(() => (generation === requestGeneration ? reorderQueue() : undefined))
    .catch((err) => console.error('Failed to reorder the thumbnail queue:', err));
  paths.forEach((path) => exifWaiting.add(path));
  void readWaitingExif();
};

const scheduleFlush = () => {
  if (flushFrame === null) flushFrame = requestAnimationFrame(flushRequests);
};

/** The photos in view in one list, without those that are only prepared around them. */
export const setPhotosInView = (list: object, paths: string[]) => {
  if (paths.length > 0) inView.set(list, paths);
  else inView.delete(list);
  if (queued.size > 0 || pending.size > 0) scheduleFlush();
};

const want = (paths: string[]) => {
  paths.forEach((path) => wantedBy.set(path, (wantedBy.get(path) ?? 0) + 1));
  const generation = requestGeneration;
  let isWanted = true;
  return () => {
    if (!isWanted || generation !== requestGeneration) return;
    isWanted = false;
    let isLeft = false;
    for (const path of paths) {
      const others = (wantedBy.get(path) ?? 1) - 1;
      if (others > 0) wantedBy.set(path, others);
      else {
        wantedBy.delete(path);
        isLeft ||= queued.has(path) || pending.has(path);
      }
    }
    if (isLeft) scheduleFlush();
  };
};

/**
 * The returned function says that the photos are no longer shown there. Those that nobody else wants then leave
 * the queue. Without that call they stay in it.
 */
export const requestThumbnails: RequestThumbnails = (paths) => {
  const release = want(paths);
  const offlineFolder = useLibraryStore.getState().offlineFolder;
  if (offlineFolder) {
    const missing = paths.filter((path) => !generated.has(path));
    missing.forEach((path) => generated.add(path));
    if (missing.length === 0) return release;
    const generation = requestGeneration;
    void invoke<CachedThumbnail[]>(Invokes.GetCachedThumbnails, { paths: missing })
      .then((cached) => {
        if (generation !== requestGeneration) return;
        if (useLibraryStore.getState().offlineFolder?.path !== offlineFolder.path) return;
        useProcessStore.getState().setProcess((state) => {
          const thumbnails = { ...state.thumbnails };
          const mediumThumbnails = { ...state.mediumThumbnails };
          for (const item of cached) {
            thumbnails[item.path] = convertFileSrc(item.thumbnailPath.replace(/\\/g, '/'));
            mediumThumbnails[item.path] = convertFileSrc(item.previewPath.replace(/\\/g, '/'));
          }
          return { thumbnails, mediumThumbnails };
        });
      })
      .catch((error) => console.error('Failed to load cached offline thumbnails:', error));
    return release;
  }

  let added = false;
  for (const path of paths) {
    if (!generated.has(path) && !pending.has(path)) {
      pending.add(path);
      added = true;
    }
  }
  // Scrolled past before its camera data was read, and back now that the thumbnail is there.
  const { exifByPath } = useLibraryStore.getState();
  const unread = paths.filter((path) => generated.has(path) && !exifByPath[path] && !exifRequested.has(path));
  unread.forEach((path) => exifWaiting.add(path));
  if (added || unread.length > 0) scheduleFlush();
  return release;
};

const REFRESH_LIMIT = 500;

/**
 * After a change that gives saved edits another look: asks again for the photos around the current one, and
 * for the others once they are scrolled to.
 */
export const refreshThumbnailsInView = () => {
  const { imageList, libraryActivePath } = useLibraryStore.getState();
  const focusPath = useEditorStore.getState().selectedImage?.path ?? libraryActivePath;
  const focusIndex = Math.max(
    0,
    imageList.findIndex((image) => image.path === focusPath),
  );
  const start = Math.max(0, focusIndex - REFRESH_LIMIT / 2);
  const paths = imageList
    .slice(start, start + REFRESH_LIMIT)
    .map((image, offset) => ({ path: image.path, distance: Math.abs(start + offset - focusIndex) }))
    .sort((a, b) => a.distance - b.distance)
    .map(({ path }) => path);
  globalImageCache.clear();
  generated.clear();
  if (paths.length > 0) {
    invoke('update_thumbnail_queue', { paths }).catch((err) => console.error('Failed to refresh thumbnails:', err));
  }
};

export const markGenerated = (path: string) => {
  generated.add(path);
  queued.delete(path);
};

export const retryThumbnail = (path: string) => {
  if (useLibraryStore.getState().offlineFolder) return;
  if (retried.has(path)) return;
  retried.add(path);
  generated.delete(path);
  useProcessStore.getState().setProcess((state) => {
    const thumbnails = { ...state.thumbnails };
    const mediumThumbnails = { ...state.mediumThumbnails };
    delete thumbnails[path];
    delete mediumThumbnails[path];
    return { thumbnails, mediumThumbnails };
  });
  requestThumbnails([path]);
};

export const clearThumbnailQueue = () => {
  requestGeneration++;
  generated.clear();
  pending.clear();
  wantedBy.clear();
  queued.clear();
  exifWaiting.clear();
  exifRequested.clear();
  sortExifRequested.clear();
  retried.clear();
  if (flushFrame !== null) cancelAnimationFrame(flushFrame);
  flushFrame = null;
  invoke('update_thumbnail_queue', { paths: [] }).catch(console.error);
};

const omit = <T>(values: Record<string, T>, keys: Set<string>) =>
  Object.fromEntries(Object.entries(values).filter(([key]) => !keys.has(key)));

/** For names that a rename gave or took away: what is known under them can belong to another photo. */
export const forgetNames = (paths: string[]) => {
  invalidateListedExif(paths);
  const names = new Set(paths);
  for (const known of [generated, pending, queued, retried, exifWaiting, exifRequested, sortExifRequested])
    names.forEach((name) => known.delete(name));
  useProcessStore.getState().setProcess(({ thumbnails, mediumThumbnails }) => ({
    thumbnails: omit(thumbnails, names),
    mediumThumbnails: omit(mediumThumbnails, names),
  }));
  useLibraryStore.getState().setLibrary(({ exifByPath, exifSortValues }) => ({
    exifByPath: omit(exifByPath, names),
    exifSortValues: omit(exifSortValues, names),
  }));
};

export const forgetThumbnails = () => {
  clearThumbnailQueue();
  useProcessStore.getState().setProcess({ thumbnails: {}, mediumThumbnails: {} });
};
