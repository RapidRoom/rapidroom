import { createElement } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import FilterExitToast from '../components/ui/FilterExitToast';
import { Invokes } from '../types/invokes';
import { ImageFlag, type ImageFile } from '../types/library';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { computeCurrentSortedLibrary, runLibrarySearch } from '../hooks/useSortedLibrary';
import {
  afterPendingLibraryMetadataWrites,
  enqueueLibraryMetadataWrite,
  givenSince,
  photosMovedAway,
} from './libraryMetadataWrites';
import { NOTHING_STEPPED } from './libraryUndo';
import { editorPhotoPath } from './rapidroom/failedPhoto';
import { areNamesTaken } from './rapidroom/pendingValues';
import { noneSaved, reportUnsaved, withoutUnsaved, type UnsavedPhoto } from './rapidroom/unsavedPhotos';

interface MetadataSnapshot {
  rating: number;
  flag: ImageFlag | null;
  color: string | null;
}
export type MetadataValues = Map<string, MetadataSnapshot>;
type Snapshot = MetadataValues;
type Field = keyof MetadataSnapshot;
const FIELDS: Field[] = ['rating', 'flag', 'color'];
/** One side of a step, with the fields that the step changed: undo and redo write only those. */
export type StepSnapshot = Map<string, MetadataSnapshot & { changed: Field[] }>;
const TOAST_ID = 'filter-exit';
let releasePreviousToast: (() => void) | undefined;

export function filterExitScope() {
  const { currentFolderPath, activeAlbumId } = useLibraryStore.getState();
  return JSON.stringify([currentFolderPath, activeAlbumId, useUIStore.getState().activeView]);
}

export function snapshotLibraryMetadata(paths: string[]): Snapshot {
  const { imageRatings, imageList } = useLibraryStore.getState();
  const images = new Map([...photosMovedAway(), ...imageList].map((image) => [image.path, image]));
  return new Map(
    paths.map((path) => {
      const image = images.get(path);
      return [
        path,
        {
          rating: imageRatings[path] ?? image?.rating ?? 0,
          flag: image?.flag ?? null,
          color: image?.label ?? image?.tags?.find((tag) => tag.startsWith('color:'))?.slice(6) ?? null,
        },
      ];
    }),
  );
}

/** What the files have, for photos that the list can lack. Without those that can't be read. */
export const readLibraryMetadata = async (paths: string[]): Promise<Snapshot> => {
  const files = await invoke<ImageFile[]>(Invokes.ReadPendingValues, { paths, complete: null });
  return new Map(
    files.map(({ path, rating, flag, label }) => [
      path,
      { rating: rating ?? 0, flag: flag ?? null, color: label ?? null },
    ]),
  );
};

export const stepSnapshot = (values: Snapshot, otherSide: Snapshot): StepSnapshot =>
  new Map(
    [...values].map(([path, value]) => [
      path,
      { ...value, changed: FIELDS.filter((field) => value[field] !== otherSide.get(path)?.[field]) },
    ]),
  );

function restoreFields(snapshot: Snapshot, fields: Field[], ratingWrite = false) {
  useLibraryStore.getState().setLibrary((state) => {
    const imageRatings = { ...state.imageRatings };
    if (fields.includes('rating')) {
      const loaded = new Set(state.imageList.map((image) => image.path));
      snapshot.forEach((value, path) => {
        if (loaded.has(path)) imageRatings[path] = value.rating;
      });
    }
    return {
      imageRatings,
      imageList: state.imageList.map((image) => {
        const value = snapshot.get(image.path);
        if (!value) return image;
        const tags = (image.tags ?? []).filter((tag) => !tag.startsWith('color:'));
        if (value.color) tags.push(`color:${value.color}`);
        return {
          ...image,
          flag: fields.includes('flag')
            ? value.flag
            : ratingWrite && value.rating > 0 && image.flag === ImageFlag.Reject
              ? null
              : image.flag,
          tags: fields.includes('color') ? tags : image.tags,
          label: fields.includes('color') ? value.color : image.label,
        };
      }),
    };
  });
}

const gonePhotos = new Set<string>();
/** Undo and redo leave deleted and moved photos alone: a write would create a sidecar without a photo. */
export const noteGonePhotos = (paths: string[]) => paths.forEach((path) => gonePhotos.add(path));
export const noteNewPhotos = (paths: string[]) => paths.forEach((path) => gonePhotos.delete(path));
/** Photos that are gone stay gone when their folder moves. `relocate` gives `null` for a path the folder now covers. */
export const relocateGonePhotos = (relocate: (path: string) => string | null) => {
  const paths = [...gonePhotos].map(relocate).filter((path) => path !== null);
  gonePhotos.clear();
  noteGonePhotos(paths);
};
let moving: Promise<unknown> | null = null;
/** Undo, redo and the messages about missing photos wait for `move`. */
export const waitForMove = <T>(move: Promise<T>): Promise<T> => {
  const done = Promise.allSettled([moving, move]).then(() => {
    if (moving === done) moving = null;
  });
  moving = done;
  return move;
};
/** Like `waitForMove`; the photos that it took elsewhere leave the grid at once. */
export const trackPhotoMove = <T extends { moved: Record<string, string> }>(move: Promise<T>): Promise<T> => {
  return waitForMove(
    move.then((result) => {
      noteGonePhotos(Object.keys(result.moved));
      noteNewPhotos(Object.values(result.moved));
      useLibraryStore.getState().setLibrary(({ imageList }) => ({
        imageList: imageList.filter(({ path }) => !Object.hasOwn(result.moved, path.split('?vc=')[0])),
      }));
      return result;
    }),
  );
};

const isGone = (path: string) => gonePhotos.has(path) || gonePhotos.has(path.split('?vc=')[0]);

/** Those of `paths` that the app did not delete or take elsewhere, also by a move that is still running. */
export async function photosLeft(paths: string[]) {
  while (moving && !areNamesTaken(paths)) await moving;
  // A photo that came back under its path is listed again.
  const listed = new Set(useLibraryStore.getState().imageList.map((image) => image.path));
  return paths.filter((path) => listed.has(path) || !isGone(path));
}

/** For an undo step: how many of its photos are left out. */
export const goneFrom = (paths: () => Iterable<string>) => async () => {
  const all = [...new Set(paths())];
  return all.length - (await photosLeft(all)).length;
};

export const wasTakenAway = async (path: string) => (await photosLeft([path])).length === 0;

/** Writes the values of the step and gives its photos that are left. Those that can't be saved go to `unsaved`. */
function restoreMetadata(step: StepSnapshot, unsaved: UnsavedPhoto[]) {
  const current = snapshotLibraryMetadata([...step.keys()]);
  const listed = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const snapshot: Snapshot = new Map(
    [...step]
      .filter(([path]) => listed.has(path) || !isGone(path))
      .map(([path, { changed, ...value }]) => {
        const now = current.get(path);
        // The values of a pending photo were not read yet.
        if (!now || !listed.has(path) || listed.get(path)?.is_pending) return [path, value];
        return [path, { ...now, ...Object.fromEntries(changed.map((field) => [field, value[field]])) }];
      }),
  );
  for (const field of FIELDS) {
    const groups = new Map<MetadataSnapshot[Field], string[]>();
    snapshot.forEach((value, path) => {
      // A positive rating clears Reject on disk even when its old value was unchanged.
      const { changed } = step.get(path)!;
      const resendReject =
        field === 'flag' && value.flag === ImageFlag.Reject && value.rating > 0 && changed.includes('rating');
      if (!changed.includes(field) && !resendReject) return;
      const same = groups.get(value[field]);
      if (same) same.push(path);
      else groups.set(value[field], [path]);
    });
    groups.forEach((paths, value) => {
      enqueueLibraryMetadataWrite({
        paths,
        values: { [field]: value },
        apply: (shown) => {
          const before = snapshotLibraryMetadata(shown);
          const desired = new Map(shown.map((path) => [path, snapshot.get(path)!]));
          restoreFields(desired, [field], field === 'rating');
          return () => restoreFields(before, field === 'rating' ? ['rating', 'flag'] : [field]);
        },
        save: () =>
          field === 'rating'
            ? invoke<UnsavedPhoto[]>(Invokes.SetRatingForPaths, { paths, rating: value })
            : field === 'flag'
              ? invoke<UnsavedPhoto[]>(Invokes.SetFlagForPaths, { paths, flag: value })
              : invoke<UnsavedPhoto[]>(Invokes.SetColorLabelForPaths, { paths, color: value }),
        unsaved,
        onError: (error) => unsaved.push(...noneSaved(paths, error)),
      });
    });
  }
  return [...snapshot.keys()];
}

/** `complete` is for a step that still reads what some of its photos had. */
export async function restoreLibraryMetadata(
  snapshot: StepSnapshot,
  complete?: Promise<unknown>,
): Promise<typeof NOTHING_STEPPED | boolean> {
  const pressedAt = performance.now();
  await complete;
  while (moving) await moving;
  // What the user gave a photo while the undo waited is newer.
  const newer = new Map(FIELDS.map((field) => [field, givenSince(field, pressedAt)]));
  const step: StepSnapshot = new Map(
    [...snapshot].map(([path, value]) => [
      path,
      { ...value, changed: value.changed.filter((field) => !newer.get(field)!.has(path)) },
    ]),
  );
  // One write for each old value: a photo that fails alone must not make the whole step fail (#1218).
  const unsaved: UnsavedPhoto[] = [];
  const paths = restoreMetadata(step, unsaved);
  if (paths.length === 0) return NOTHING_STEPPED;
  return new Promise((resolve) => {
    afterPendingLibraryMetadataWrites(() => {
      reportUnsaved(unsaved, paths);
      const isDone = unsaved.length === 0 || withoutUnsaved(paths, unsaved).length > 0;
      void runLibrarySearch().then(() => resolve(isDone));
    });
  });
}

/** After a rename, its photos' names can belong to other photos. */
export function dropFilterExitUndo() {
  if (!releasePreviousToast) return;
  releasePreviousToast();
  toast.dismiss(TOAST_ID);
}

export function showFilterExitUndo(activePath: string, count: number, snapshot: StepSnapshot, selection: string[]) {
  releasePreviousToast?.();
  const scope = filterExitScope();
  // A stack can have photos that the list does not show.
  const loadedThen = new Set(useLibraryStore.getState().imageList.map((image) => image.path));
  const listed = [...snapshot.keys()].filter((path) => loadedThen.has(path));
  let valid = true;
  const release = () => {
    valid = false;
    unsubscribeLibrary();
    unsubscribeUI();
    if (releasePreviousToast === release) releasePreviousToast = undefined;
  };
  const dismissOnScopeChange = () => {
    if (filterExitScope() === scope) return;
    release();
    toast.dismiss(TOAST_ID);
  };
  const unsubscribeLibrary = useLibraryStore.subscribe(dismissOnScopeChange);
  const unsubscribeUI = useUIStore.subscribe(dismissOnScopeChange);
  releasePreviousToast = release;
  const content = createElement(FilterExitToast, {
    fileName: activePath.split('?vc=')[0].split(/[\\/]/).pop() ?? '',
    count,
    onUndo: () => {
      if (!valid) return;
      release();
      toast.dismiss(TOAST_ID);
      const view = useUIStore.getState().activeView;
      const active = view === 'editor' ? editorPhotoPath() : useLibraryStore.getState().libraryActivePath;
      afterPendingLibraryMetadataWrites(() => {
        if (filterExitScope() !== scope) return;
        const loaded = new Set(useLibraryStore.getState().imageList.map((image) => image.path));
        if (listed.some((path) => !loaded.has(path))) return;
        void restoreLibraryMetadata(snapshot).then(() => {
          const current = view === 'editor' ? editorPhotoPath() : useLibraryStore.getState().libraryActivePath;
          if (
            useUIStore.getState().activeView !== view ||
            useUIStore.getState().cullingModalState.isOpen ||
            current !== active
          )
            return;
          const visible = computeCurrentSortedLibrary();
          const paths = new Set(visible.map((image) => image.path));
          if (!paths.has(activePath)) return;
          useLibraryStore.getState().setLibrary({
            multiSelectedPaths: selection.includes(activePath)
              ? selection.filter((path) => paths.has(path))
              : [activePath],
            libraryActivePath: activePath,
            selectionAnchorPath: activePath,
          });
          useUIStore.getState().imageSelectHandler?.(activePath, view === 'editor');
        });
      });
    },
  });
  if (toast.isActive(TOAST_ID)) toast.update(TOAST_ID, { render: content, autoClose: 5000, onClose: release });
  else toast(content, { toastId: TOAST_ID, onClose: release });
}
