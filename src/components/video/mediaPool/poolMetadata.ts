import { useEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { create } from 'zustand';
import { Invokes } from '../../../types/invokes';
import { ImageFile, ImageFlag } from '../../../types/library';
import { MediaRef } from '../../../types/video';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { findImage } from '../../../utils/imageFlags';
import { KeywordPath, sameKeywords } from '../../../utils/keywords';
import { snapshotLibraryMetadata, type MetadataValues } from '../../../utils/filterExitUndo';
import { enqueueLibraryMetadataWrite, keepLibraryMetadataWrites } from '../../../utils/libraryMetadataWrites';
import { recordMediaValues } from '../../../utils/rapidroom/mediaListSteps';
import { runWhenRead } from '../../../utils/rapidroom/pendingValues';
import { openProjectId } from '../../../utils/rapidroom/projectUndo';
import { noneSaved, reportUnsaved, type UnsavedPhoto } from '../../../utils/rapidroom/unsavedPhotos';
import type { GivenValues } from '../../../utils/rapidroom/valueSteps';

export interface PoolMeta {
  rating: number;
  flag: ImageFlag | null;
  label: string | null;
  keywords: Array<KeywordPath>;
  modified: number;
}

interface PoolMetaState {
  files: Record<string, PoolMeta>;
  captured: Record<string, string | null>;
}

const EXIF_CHUNK_SIZE = 250;

const usePoolMeta = create<PoolMetaState>(() => ({ files: {}, captured: {} }));

const requested = new Set<string>();
const dated = new Set<string>();

const withLibrary = (meta: PoolMeta, image: ImageFile, ratings: Record<string, number>): PoolMeta => {
  if (image.is_pending) return meta;
  const next = {
    ...meta,
    rating: ratings[image.path] ?? image.rating ?? 0,
    flag: image.flag ?? null,
    label: image.label ?? null,
    keywords: image.keywords ?? [],
  };
  return next.rating === meta.rating &&
    next.flag === meta.flag &&
    next.label === meta.label &&
    sameKeywords(next.keywords, meta.keywords)
    ? meta
    : next;
};

const loadFiles = async (paths: Array<string>) => {
  const todo = paths.filter((path) => !requested.has(path));
  if (todo.length === 0) return;
  todo.forEach((path) => requested.add(path));
  try {
    const readAt = performance.now();
    const read = await invoke<Array<ImageFile>>(Invokes.GetAlbumImages, { paths: todo });
    const files = keepLibraryMetadataWrites(read, readAt);
    const { imageList, imageRatings } = useLibraryStore.getState();
    const shown = new Map(imageList.map((image) => [image.path, image]));
    const loaded = files.map((file): [string, PoolMeta] => {
      const meta = {
        rating: file.rating ?? 0,
        flag: file.flag ?? null,
        label: file.label ?? null,
        keywords: file.keywords ?? [],
        modified: file.modified,
      };
      const image = shown.get(file.path);
      return [file.path, image ? withLibrary(meta, image, imageRatings) : meta];
    });
    usePoolMeta.setState((state) => ({ files: { ...state.files, ...Object.fromEntries(loaded) } }));
  } catch (err) {
    todo.forEach((path) => requested.delete(path));
    console.error('Failed to load media metadata:', err);
  }
};

const loadCaptured = async (paths: Array<string>) => {
  const todo = paths.filter((path) => !dated.has(path));
  todo.forEach((path) => dated.add(path));
  for (let index = 0; index < todo.length; index += EXIF_CHUNK_SIZE) {
    const chunk = todo.slice(index, index + EXIF_CHUNK_SIZE);
    try {
      const exif = await invoke<Record<string, Record<string, string>>>(Invokes.ReadExifForPaths, { paths: chunk });
      const found = chunk.map((path): [string, string | null] => [path, exif[path]?.DateTimeOriginal ?? null]);
      usePoolMeta.setState((state) => ({ captured: { ...state.captured, ...Object.fromEntries(found) } }));
    } catch (err) {
      chunk.forEach((path) => dated.delete(path));
      console.error('Failed to read capture dates:', err);
    }
  }
};

useLibraryStore.subscribe((state, previous) => {
  if (requested.size === 0 || (state.imageList === previous.imageList && state.imageRatings === previous.imageRatings))
    return;
  const { files } = usePoolMeta.getState();
  let next: Record<string, PoolMeta> | null = null;
  for (const image of state.imageList) {
    const meta = files[image.path];
    if (!meta) continue;
    const merged = withLibrary(meta, image, state.imageRatings);
    if (merged === meta) continue;
    next ??= { ...files };
    next[image.path] = merged;
  }
  if (next) usePoolMeta.setState({ files: next });
});

const colorOf = (image: { label?: string | null; tags?: Array<string> | null } | undefined) =>
  image?.label ?? image?.tags?.find((tag) => tag.startsWith('color:'))?.slice(6) ?? null;

const withLabel = (image: ImageFile, label: string | null): ImageFile => ({
  ...image,
  label,
  tags: [...(image.tags ?? []).filter((tag) => !tag.startsWith('color:')), ...(label ? [`color:${label}`] : [])],
});

const patchMedia = (
  paths: Array<string>,
  patch: (meta: PoolMeta) => PoolMeta,
  image: (image: ImageFile) => ImageFile,
  rating?: number,
) => {
  const changed = new Set(paths);
  const { files } = usePoolMeta.getState();
  const { imageList, imageRatings } = useLibraryStore.getState();
  usePoolMeta.setState((state) => ({
    files: Object.fromEntries(
      Object.entries(state.files).map(([path, meta]) => [path, changed.has(path) ? patch(meta) : meta]),
    ),
  }));
  useLibraryStore.getState().setLibrary((state) => ({
    imageList: state.imageList.map((entry) => (changed.has(entry.path) ? image(entry) : entry)),
    ...(rating === undefined
      ? {}
      : {
          imageRatings: {
            ...state.imageRatings,
            // Not for those that the grid does not show: an undo could not take it back there.
            ...Object.fromEntries(
              state.imageList.filter((entry) => changed.has(entry.path)).map((entry) => [entry.path, rating]),
            ),
          },
        }),
  }));
  return () => {
    const before = new Map(
      paths.map((path) => {
        const image = findImage(imageList, path) ?? files[path];
        return [
          path,
          {
            rating: imageRatings[path] ?? files[path]?.rating ?? 0,
            flag: image?.flag ?? null,
            label: colorOf(image),
          },
        ];
      }),
    );
    usePoolMeta.setState((state) => ({
      files: Object.fromEntries(
        Object.entries(state.files).map(([path, meta]) => [
          path,
          files[path] && before.has(path) ? { ...meta, ...before.get(path) } : meta,
        ]),
      ),
    }));
    useLibraryStore.getState().setLibrary((state) => ({
      imageList: state.imageList.map((entry) => {
        const values = before.get(entry.path);
        if (!values) return entry;
        const image = { ...entry, flag: values.flag };
        return colorOf(image) === values.label ? image : withLabel(image, values.label);
      }),
      ...(rating === undefined
        ? {}
        : {
            imageRatings: {
              ...state.imageRatings,
              ...Object.fromEntries([...before].map(([path, values]) => [path, values.rating])),
            },
          }),
    }));
  };
};

const metaOf = (path: string | undefined) => (path ? usePoolMeta.getState().files[path] : undefined);

const LABELS = {
  rating: (count: number) => i18n.t('library.navigator.actions.rating', { count }),
  flag: (count: number) => i18n.t('library.navigator.actions.flag', { count }),
  colorLabel: (count: number) => i18n.t('library.navigator.actions.colorLabel', { count }),
};

/** What the app knows of these photos. The grid is not asked for those that it does not show. */
const knownValues = (paths: Array<string>): MetadataValues => {
  const { imageList } = useLibraryStore.getState();
  const listed = new Set(imageList.filter((image) => !image.is_pending).map((image) => image.path));
  const known = snapshotLibraryMetadata(paths.filter((path) => listed.has(path)));
  for (const path of paths) {
    const meta = metaOf(path);
    if (meta && !known.has(path)) known.set(path, { rating: meta.rating, flag: meta.flag, color: meta.label });
  }
  return known;
};

const readAgain = (paths: Array<string>) => {
  const shown = paths.filter((path) => requested.delete(path));
  if (shown.length > 0) void loadFiles(shown);
};

/** Once no rename of the photos runs. */
const giveMedia = (
  asked: Array<string>,
  given: (paths: Array<string>) => GivenValues,
  apply: (shown: Array<string>, given: GivenValues) => () => void,
  send: (paths: Array<string>, given: GivenValues) => Promise<UnsavedPhoto[]>,
) => {
  if (asked.length === 0) return;
  const project = openProjectId();
  const give = (paths: Array<string>) => {
    const values = given(paths);
    const label = LABELS[Object.keys(values)[0] as keyof typeof LABELS];
    const step = recordMediaValues(project, label, paths, values, knownValues(paths), readAgain);
    const { colorLabel, ...starsOrFlag } = values;
    enqueueLibraryMetadataWrite({
      paths,
      values: colorLabel === undefined ? starsOrFlag : { color: colorLabel },
      apply: (shown) => apply(shown, values),
      save: () => step.save(() => send(paths, values)),
      onPartlySaved: step.leaveOut,
      onError: (err) => {
        step.leaveOut(paths);
        reportUnsaved(noneSaved(paths, err), paths);
      },
    });
  };
  if (!runWhenRead(asked, (now) => give(asked.map(now)), undefined, project)) give(asked);
};

export const rateMedia = (paths: Array<string>, rating: number) =>
  giveMedia(
    paths,
    ([path]) => {
      const first = metaOf(path);
      return { rating: rating === (first?.rating ?? 0) && first?.flag !== ImageFlag.Reject ? 0 : rating };
    },
    (shown, { rating: next = 0 }) => {
      const unreject = <T extends { flag?: ImageFlag | null }>(entry: T): T =>
        next > 0 && entry.flag === ImageFlag.Reject ? { ...entry, flag: null } : entry;
      return patchMedia(shown, (meta) => unreject({ ...meta, rating: next }), unreject, next);
    },
    (photos, { rating: next }) => invoke<UnsavedPhoto[]>(Invokes.SetRatingForPaths, { paths: photos, rating: next }),
  );

export const flagMedia = (paths: Array<string>, flag: ImageFlag | null) =>
  giveMedia(
    paths,
    () => ({ flag }),
    (shown) =>
      patchMedia(
        shown,
        (meta) => ({ ...meta, flag }),
        (image) => ({ ...image, flag }),
      ),
    (photos) => invoke<UnsavedPhoto[]>(Invokes.SetFlagForPaths, { paths: photos, flag }),
  );

export const toggleMediaFlag = (paths: Array<string>, flag: ImageFlag) =>
  flagMedia(paths, metaOf(paths[0])?.flag === flag ? null : flag);

export const labelMedia = (paths: Array<string>, color: string | null) =>
  giveMedia(
    paths,
    ([path]) => ({ colorLabel: color !== null && color === (metaOf(path)?.label ?? null) ? null : color }),
    (shown, { colorLabel: label = null }) =>
      patchMedia(
        shown,
        (meta) => ({ ...meta, label }),
        (image) => withLabel(image, label),
      ),
    (photos, { colorLabel }) =>
      invoke<UnsavedPhoto[]>(Invokes.SetColorLabelForPaths, { paths: photos, color: colorLabel }),
  );

const joinPaths = (media: Array<MediaRef>, include: (media: MediaRef) => boolean) =>
  media
    .filter(include)
    .map((entry) => entry.path)
    .join('\n');

export const usePoolMetadata = (media: Array<MediaRef>, wantsDates: boolean) => {
  const files = usePoolMeta((state) => state.files);
  const captured = usePoolMeta((state) => state.captured);
  const filePaths = useMemo(() => joinPaths(media, (entry) => entry.kind !== 'sequence'), [media]);
  const stillPaths = useMemo(() => joinPaths(media, (entry) => entry.kind === 'image'), [media]);

  useEffect(() => {
    if (filePaths) void loadFiles(filePaths.split('\n'));
  }, [filePaths]);

  useEffect(() => {
    if (wantsDates && stillPaths) void loadCaptured(stillPaths.split('\n'));
  }, [wantsDates, stillPaths]);

  return { files, captured };
};
