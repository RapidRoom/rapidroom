import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { Invokes } from '../types/invokes';
import { ExifSortValues } from '../types/library';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { globalImageCache } from './ImageLRUCache';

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
let requestGeneration = 0;
let flushFrame: number | null = null;

const EXIF_CHUNK_SIZE = 2000;

// While an offline folder is shown, the backend answers from the catalog and never opens the files.
const offlineArgs = () => (useLibraryStore.getState().offlineFolder ? { offline: true } : {});

export const readSortValues = async (paths: string[]) => {
  const offline = offlineArgs();
  const chunks: string[][] = [];
  for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) chunks.push(paths.slice(i, i + EXIF_CHUNK_SIZE));
  const values: Record<string, ExifSortValues> = {};
  await Promise.all(
    chunks.map((chunk) =>
      invoke<ExifSortValues[]>(Invokes.ReadSortValues, { paths: chunk, ...offline })
        .then((result) => chunk.forEach((path, i) => (values[path] = result[i])))
        .catch((err) => console.error('Failed to read sort values:', err)),
    ),
  );
  return values;
};

export const loadSortValues = async (paths: string[]) => {
  const { exifSortValues } = useLibraryStore.getState();
  const missing = paths.filter((path) => !exifSortValues[path] && !sortExifRequested.has(path));
  if (missing.length === 0) return;
  missing.forEach((path) => sortExifRequested.add(path));
  const generation = requestGeneration;
  const values = await readSortValues(missing);
  if (generation !== requestGeneration) return;
  useLibraryStore.getState().setLibrary((state) => ({ exifSortValues: { ...state.exifSortValues, ...values } }));
};

export const loadExif = async (paths: string[]) => {
  const { exifByPath } = useLibraryStore.getState();
  const missing = paths.filter((path) => !exifByPath[path] && !exifRequested.has(path));
  missing.forEach((path) => exifRequested.add(path));
  const generation = requestGeneration;
  const offline = offlineArgs();
  for (let i = 0; i < missing.length; i += EXIF_CHUNK_SIZE) {
    try {
      const exif = await invoke<Record<string, Record<string, string>>>(Invokes.ReadExifForPaths, {
        paths: missing.slice(i, i + EXIF_CHUNK_SIZE),
        ...offline,
      });
      if (generation !== requestGeneration) return;
      if (Object.keys(exif).length > 0) {
        useLibraryStore.getState().setLibrary((state) => ({ exifByPath: { ...state.exifByPath, ...exif } }));
      }
    } catch (err) {
      console.error('Failed to read EXIF:', err);
    }
  }
};

const flushRequests = () => {
  flushFrame = null;
  const paths = Array.from(pending);
  pending.clear();
  if (paths.length === 0) return;
  invoke('update_thumbnail_queue', { paths }).catch((err) => {
    console.error('Failed to update thumbnail queue:', err);
  });
  void loadExif(paths);
};

export const requestThumbnails = (paths: string[]) => {
  const offlineFolder = useLibraryStore.getState().offlineFolder;
  if (offlineFolder) {
    const missing = paths.filter((path) => !generated.has(path));
    missing.forEach((path) => generated.add(path));
    if (missing.length === 0) return;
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
    return;
  }

  let added = false;
  for (const path of paths) {
    if (!generated.has(path) && !pending.has(path)) {
      pending.add(path);
      added = true;
    }
  }
  if (added && flushFrame === null) flushFrame = requestAnimationFrame(flushRequests);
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
  const names = new Set(paths);
  for (const known of [generated, pending, retried, exifRequested, sortExifRequested])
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
