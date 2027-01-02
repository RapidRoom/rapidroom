import {
  filterExitScope,
  goneFrom,
  photosLeft,
  readLibraryMetadata,
  restoreLibraryMetadata,
  showFilterExitUndo,
  snapshotLibraryMetadata,
  stepSnapshot,
  type StepSnapshot,
} from '../utils/filterExitUndo';
import { useCallback, useMemo } from 'react';
import {
  applyKeywordChange,
  hasKeyword,
  keywordKey,
  keywordLeaf,
  keywordsOf,
  resolveKeyword,
  type KeywordChange,
  type KeywordPath,
} from '../utils/keywords';
import { paintKeyword, useOrganizeStore } from '../store/useOrganizeStore';
import { createAlbum, renameAlbum, undoable } from '../utils/libraryOps';
import { albumParentId } from '../store/useNavigatorStore';
import { invoke } from '@tauri-apps/api/core';
import i18n, { type ParseKeys } from 'i18next';
import { toast } from 'react-toastify';
import { findAlbumItem, useLibraryStore } from '../store/useLibraryStore';
import { canvasToolState, useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { isProjectPath, photoEditorImage, videoKind } from '../store/videoIntegration';
import { reviewKindOf } from '../store/useReviewStore';
import { Invokes } from '../types/invokes';
import { ImageFile, ImageFlag, type FolderNode } from '../types/library';
import { LibraryDisplayMode } from '../types/settings';
import { activeCullingPane, cullingPanePaths } from '../utils/cullingPanes';
import { globalImageCache } from '../utils/ImageLRUCache';
import { useSettingsStore } from '../store/useSettingsStore';
import { computeCurrentSortedLibrary, runLibrarySearch } from './useSortedLibrary';
import { expandStackPaths } from '../utils/photoStacks';
import { applyTagChange, type TagChange } from '../utils/tagChange';
import { getReferenceLabel, isReferenceCandidate } from '../utils/referenceView';
import { findImage, getImageFlag, restoreFlags, toggledFlag, withFlag } from '../utils/imageFlags';
import {
  afterPendingLibraryMetadataWrites,
  enqueueLibraryMetadataWrite,
  getPendingLibraryVisibleOrder,
  photosMovedAway,
  setPhotosMovedAway,
  noteLibraryWriteFailure,
  sendValues,
  trackKeywordWrite,
  trackSentValues,
  writeMovedAway,
} from '../utils/libraryMetadataWrites';
import { editorPhotoPath } from '../utils/rapidroom/failedPhoto';
import { reloadExif } from '../utils/thumbnails';
import { nameList } from '../utils/rapidroom/nameList';
import {
  noneSaved,
  reportUnsaved,
  savedPhotosStep,
  withoutUnsaved,
  type UnsavedPhoto,
} from '../utils/rapidroom/unsavedPhotos';
import { errorText } from '../utils/errors';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { expandShownGroups } from '../utils/groupingMode';
import {
  areNamesTaken,
  askedAt,
  inValueOrder,
  newestWaitingAt,
  readAfterRenames,
  reportUnread,
  runWhenRead,
  unreadPaths,
  useWaitingStars,
  valuesRead,
  type GivenStars,
  type ValueEdit,
} from '../utils/rapidroom/pendingValues';
import { forgetLibraryChange, NOTHING_STEPPED, recordLibraryChange, type LibraryChange } from '../utils/libraryUndo';

/** The photos side by side in Culling, or `null` in any other view. */
export const shownCullingPanes = () => {
  const { multiSelectedPaths, activeAlbumId, cullingPanePaths: shownPanes } = useLibraryStore.getState();
  const inCullingPanes =
    useUIStore.getState().activeView === 'library' &&
    !reviewKindOf(activeAlbumId) &&
    useSettingsStore.getState().appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull;
  return inCullingPanes ? (shownPanes ?? cullingPanePaths(multiSelectedPaths)) : null;
};

/** In Culling, also with one photo: the shown photos, and the one that the keys act on. */
export const cullingTarget = () => {
  const shown = shownCullingPanes();
  const active = shown && activeCullingPane(shown, useLibraryStore.getState().libraryActivePath);
  return active ? { shown, active } : null;
};

/** While photos are compared in Culling: the shown ones, and the one that the keys act on. */
export const cullingComparison = () =>
  useLibraryStore.getState().multiSelectedPaths.length > 1 ? cullingTarget() : null;

export const resolveTargetPaths = (paths?: string[], exact = false) => {
  const { multiSelectedPaths, imageList } = useLibraryStore.getState();
  const selectedImage = photoEditorImage();
  const shownSelection = shownCullingPanes() ?? multiSelectedPaths;

  const selectedPaths = (
    paths || (shownSelection.length > 0 ? shownSelection : selectedImage ? [selectedImage.path] : [])
  ).filter((path) => !isProjectPath(path));

  // `exact`: the caller named every file it means, so RAW+JPEG groups and stacks are not widened.
  if (exact) return { selectedPaths, applyToStack: false, expandedPaths: [...new Set(selectedPaths)] };

  const applyToStack = useLibraryStore.getState().applyMetadataToStack;
  const stackPaths = applyToStack ? expandStackPaths(imageList, selectedPaths) : selectedPaths;
  return {
    selectedPaths,
    applyToStack,
    expandedPaths: expandShownGroups(imageList, stackPaths),
  };
};

/** For an action that waited for the values: without the photos that could not be read. */
const readTargets = (paths?: string[], exact?: boolean) => {
  const targets = resolveTargetPaths(paths, exact);
  const unread = unreadPaths();
  const isRead = (path: string) => !unread.has(path);
  return {
    selectedPaths: targets.selectedPaths.filter(isRead),
    expandedPaths: targets.expandedPaths.filter(isRead),
    // The backend would look for the whole stack by itself.
    applyToStack: targets.applyToStack && unread.size === 0,
  };
};
// Drops the photo held open in the editor session; the library selection stays as it is.
export const clearOpenEditorImage = () => {
  if (videoKind() === 'project') return;

  useEditorStore.getState().setEditor({
    selectedImage: null,
    finalPreviewUrl: null,
    uncroppedAdjustedPreviewUrl: null,
    histogram: null,
    waveform: null,
    activeMaskId: null,
    activeMaskContainerId: null,
    activeAiPatchContainerId: null,
    activeAiSubMaskId: null,
    ...canvasToolState(),
    activeRelightLightId: null,
  });
};

export const clearLibrarySelection = () => {
  useLibraryStore.getState().setLibrary({
    multiSelectedPaths: [],
    libraryActivePath: null,
    selectionAnchorPath: null,
  });

  clearOpenEditorImage();
};

function trackMetadataExit(paths: string[], written: Parameters<typeof writeMovedAway>[0]['values']) {
  let metadata: StepSnapshot = new Map();
  let members: StepSnapshot = new Map();
  let hiddenPaths: string[] = [];
  const visiblePaths = () => new Set(computeCurrentSortedLibrary().map((image) => image.path));
  return {
    capture: (apply: () => () => void, saved: string[]) => {
      const values = snapshotLibraryMetadata(paths);
      const before = visiblePaths();
      const undo = apply();
      writeMovedAway({ paths: saved, values: written });
      metadata = stepSnapshot(values, snapshotLibraryMetadata(paths));
      const after = visiblePaths();
      hiddenPaths = paths.filter((path) => before.has(path) && !after.has(path));
      return undo;
    },
    /** What photos of the stack had that are not in the list. */
    addMembers: (before: StepSnapshot) => void (members = before),
    snapshot: () => ({ metadata: new Map([...metadata, ...members]), hiddenPaths }),
  };
}

type StarsOrFlag = { rating: number } | { flag: ImageFlag | null };
type StackMembers = { before: StepSnapshot; after: StepSnapshot };

/** A folder lists all photos of its stacks; an album or a view of the library can have some of them. */
const mayMissMembers = (paths: string[]) => {
  const { activeAlbumId, imageList } = useLibraryStore.getState();
  const images = paths.map((path) => findImage(imageList, path));
  return activeAlbumId === null ? images.includes(undefined) : images.some((image) => !image || !!image.stack);
};

/**
 * A star or flag for the whole stack also reaches members that the list does not have, such as in an album.
 * `save` notes what they have, right before the write, for the step that `complete` holds back until then.
 */
const unlistedMembers = (paths: string[], written: StarsOrFlag) => {
  let settle = () => {};
  const complete = new Promise<void>((resolve) => (settle = resolve));
  const read = async (): Promise<StackMembers | null> => {
    const listed = new Set(paths);
    const members = await invoke<string[]>(Invokes.StackMemberPaths, { paths });
    const unlisted = members.filter((path) => !listed.has(path));
    if (unlisted.length === 0) return null;
    const before = await readLibraryMetadata(unlisted);
    const clearsReject = 'rating' in written && written.rating > 0;
    const after = new Map(
      [...before].map(([path, value]) => {
        const flag = clearsReject && value.flag === ImageFlag.Reject ? null : value.flag;
        return [path, { ...value, flag, ...written }];
      }),
    );
    return { before: stepSnapshot(before, after), after: stepSnapshot(after, before) };
  };
  const save = async <T>(note: (members: StackMembers) => void, write: () => Promise<T>) => {
    try {
      const members = await read();
      if (members) note(members);
    } finally {
      settle();
    }
    return write();
  };
  return { complete, save };
};

/** `counted` are the photos that the label counts. */
const recordMetadataChange = (
  label: (count: number) => string,
  counted: string[],
  before: StepSnapshot,
  after = stepSnapshot(snapshotLibraryMetadata([...before.keys()]), before),
  complete?: Promise<unknown>,
  at = askedAt(),
) => {
  if (![...before.values()].some(({ changed }) => changed.length > 0)) return null;
  let left = counted;
  const change: LibraryChange = {
    get label() {
      return label(Math.max(1, left.length));
    },
    passesOn: true,
    countGone: goneFrom(() => before.keys()),
    undo: () => restoreLibraryMetadata(before, complete),
    redo: () => restoreLibraryMetadata(after, complete),
  };
  recordLibraryChange(change, at);
  return {
    add: (members: StackMembers) => {
      members.before.forEach((value, path) => before.set(path, value));
      members.after.forEach((value, path) => after.set(path, value));
    },
    forget: () => forgetLibraryChange(change),
    /** The step goes on with the photos that were saved. */
    leaveOut: (failed: string[]) => {
      const unsaved = new Set(failed);
      left = left.filter((path) => !unsaved.has(path));
      failed.forEach((path) => [before, after].forEach((side) => side.delete(path)));
      if (![...before.values()].some(({ changed }) => changed.length > 0)) forgetLibraryChange(change);
    },
  };
};

export const advanceWhenSaved = (
  changedPaths: string[],
  undoSnapshot?: ReturnType<typeof trackMetadataExit>['snapshot'],
): { visibleOrder: readonly ImageFile[]; onSaved?: () => void } => {
  const before = getPendingLibraryVisibleOrder() ?? computeCurrentSortedLibrary();
  const { activeView, cullingModalState, libraryPresentation } = useUIStore.getState();
  const selection = [...useLibraryStore.getState().multiSelectedPaths];
  const compared = cullingComparison()?.shown ?? [];
  const scope = filterExitScope();
  const activePath = activeView === 'editor' ? editorPhotoPath() : useLibraryStore.getState().libraryActivePath;

  if (!activePath || !changedPaths.includes(activePath) || cullingModalState.isOpen || libraryPresentation) {
    return { visibleOrder: before };
  }

  return {
    visibleOrder: before,
    onSaved: () => {
      const ui = useUIStore.getState();
      const currentPath = activeView === 'editor' ? editorPhotoPath() : useLibraryStore.getState().libraryActivePath;
      if (
        filterExitScope() !== scope ||
        ui.activeView !== activeView ||
        ui.cullingModalState.isOpen ||
        ui.libraryPresentation ||
        currentPath !== activePath
      )
        return;
      const undo = undoSnapshot?.();
      if (undo && !undo.hiddenPaths.includes(activePath)) return;
      const after = computeCurrentSortedLibrary();

      const visible = new Set(after.map((img) => img.path));
      const activeIndex = before.findIndex((img) => img.path === activePath);
      if (activeIndex === -1 || visible.has(activePath)) return;
      if (undo) {
        const hiddenCount = undo.hiddenPaths.filter((path) => !visible.has(path)).length;
        showFilterExitUndo(activePath, hiddenCount, undo.metadata, selection);
      }

      // The photos it was compared with stay, and the one that takes its place becomes active.
      if (compared.some((path) => visible.has(path))) {
        const shown = (shownCullingPanes() ?? []).filter((path) => visible.has(path));
        const path = shown[Math.min(Math.max(compared.indexOf(activePath), 0), shown.length - 1)];
        if (path) {
          useLibraryStore.getState().setLibrary((state) => ({
            libraryActivePath: path,
            multiSelectedPaths: state.multiSelectedPaths.filter((selected) => visible.has(selected)),
            selectionAnchorPath: path,
          }));
          useUIStore.getState().imageSelectHandler?.(path, false);
          return;
        }
      }

      const next =
        before.slice(activeIndex + 1).find((img) => visible.has(img.path)) ??
        before
          .slice(0, activeIndex)
          .reverse()
          .find((img) => visible.has(img.path));

      if (next) {
        useLibraryStore.getState().setLibrary({
          libraryActivePath: next.path,
          multiSelectedPaths: [next.path],
          selectionAnchorPath: next.path,
        });
        useUIStore.getState().imageSelectHandler?.(next.path, activeView === 'editor');
      } else if (activeView === 'library') {
        clearLibrarySelection();
      }
    },
  };
};

const metadataWriteCallbacks = (paths: string[], exit: ReturnType<typeof trackMetadataExit>) => {
  const advance = advanceWhenSaved(paths, exit.snapshot);
  return {
    visibleOrder: advance.visibleOrder,
    onSaved: () => {
      advance.onSaved?.();
      void runLibrarySearch();
    },
  };
};

const applyWithAutoAdvance = (changedPaths: string[], apply: () => void) => {
  const { onSaved } = advanceWhenSaved(changedPaths);
  apply();
  if (onSaved) afterPendingLibraryMetadataWrites(onSaved);
};

type ValueAction<V, O> = (value: V, paths?: string[], option?: O) => void;

type Given<V, O> = (value: V, targets: string[], option?: O) => Omit<GivenStars, 'paths'> | null;

/** The first photo with what still waits for a move, or null while its values are not read yet. */
const firstPhoto = ([first]: string[]) => {
  const { imageList, imageRatings } = useLibraryStore.getState();
  const { stars, rejected } = useWaitingStars.getState();
  const image = findImage(imageList, first);
  // A photo that is being moved can have left the list already.
  if (stars[first] === undefined && (!image || image.is_pending)) return null;
  return {
    rating: stars[first] ?? imageRatings[first] ?? image?.rating,
    isRejected: rejected[first] ?? image?.flag === ImageFlag.Reject,
  };
};

/** What `handleRate`, `handleSetFlag` and `handleToggleFlag` give. */
const givenRating: Given<number, boolean> = (rating, targets, toggle = true) => {
  const photo = firstPhoto(targets);
  if (!photo) return null;
  const stars = toggle && rating === photo.rating && !photo.isRejected ? 0 : rating;
  return stars > 0 ? { rating: stars, isRejected: false } : { rating: stars };
};
const givenFlag: Given<ImageFlag | null, unknown> = (flag) => ({ isRejected: flag === ImageFlag.Reject });
const givenToggledFlag: Given<ImageFlag, unknown> = (flag, targets) => {
  const photo = firstPhoto(targets);
  return photo && { isRejected: flag === ImageFlag.Reject && !photo.isRejected };
};

/** Toggling and undo start from the photos' values, so `action` waits until they were read. */
const afterValues =
  <V, O>(action: ValueAction<V, O>, lead?: () => string | null | undefined, given?: Given<V, O>): ValueAction<V, O> =>
  (value, paths, option) => {
    const { selectedPaths, expandedPaths, applyToStack } = resolveTargetPaths(paths);
    const first = paths ? null : lead?.();
    const targets = [...selectedPaths].sort((a, b) => Number(b === first) - Number(a === first));
    // Which photos share a stack is one of the values.
    const isStackOpen = applyToStack && useLibraryStore.getState().imageList.some((image) => image.is_pending);
    let before: ImageFile[] = [];
    const shownStars = () => {
      const stars = given?.(value, targets, option);
      return stars ? { ...stars, paths: expandedPaths } : undefined;
    };
    const act = (now: (path: string) => string) => {
      const known = new Set([...useLibraryStore.getState().imageList, ...photosMovedAway()].map(({ path }) => path));
      const moved = before.map((image) => ({ ...image, path: now(image.path) }));
      setPhotosMovedAway([...photosMovedAway(), ...moved.filter(({ path }) => !known.has(path))]);
      reportUnread(expandedPaths.map(now));
      action(value, targets.map(now), option);
      if (newestWaitingAt() === null) setPhotosMovedAway([]);
    };
    const waits = runWhenRead(isStackOpen ? undefined : expandedPaths, act, shownStars);
    if (!waits) return action(value, paths, option);
    const { imageList, imageRatings } = useLibraryStore.getState();
    const affected = new Set(expandedPaths);
    before = imageList
      .filter(({ path, is_pending }) => affected.has(path) && !is_pending)
      .map((image) => ({ ...image, rating: imageRatings[image.path] ?? image.rating }));
  };

export function useLibraryActions(handleImageSelect?: (path: string, openInEditor?: boolean) => void) {
  const handleRate = useCallback((newRating: number, paths?: string[], toggle = true) => {
    if (!guardOfflineCommand(Invokes.SetRatingForPaths)) return;
    const { imageRatings, setLibrary } = useLibraryStore.getState();
    const imageList = [...useLibraryStore.getState().imageList, ...photosMovedAway()];

    const { selectedPaths, expandedPaths: pathsToRate, applyToStack } = readTargets(paths);
    if (selectedPaths.length === 0) return;

    const isRejected = getImageFlag(imageList, selectedPaths[0]) === ImageFlag.Reject;
    const currentRating = imageRatings[selectedPaths[0]] ?? findImage(imageList, selectedPaths[0])?.rating ?? 0;
    const finalRating = toggle && newRating === currentRating && !isRejected ? 0 : newRating;

    const exit = trackMetadataExit(pathsToRate, { rating: finalRating });
    const label = (count: number) => i18n.t('library.navigator.actions.rating', { count });
    const stack =
      applyToStack && mayMissMembers(pathsToRate) ? unlistedMembers(pathsToRate, { rating: finalRating }) : null;
    const at = askedAt();
    let change: ReturnType<typeof recordMetadataChange> = null;
    const write = () =>
      invoke<UnsavedPhoto[]>(Invokes.SetRatingForPaths, {
        paths: pathsToRate,
        rating: finalRating,
        ...(applyToStack ? { applyToStack: true } : {}),
      });
    const noteMembers = (members: StackMembers) => {
      exit.addMembers(members.before);
      if (change) change.add(members);
      else change = recordMetadataChange(label, selectedPaths, members.before, members.after, undefined, at);
    };
    enqueueLibraryMetadataWrite({
      paths: pathsToRate,
      values: { rating: finalRating },
      apply: (shown) =>
        exit.capture(() => {
          const previous = useLibraryStore.getState();
          setLibrary((state) => {
            const newRatings = { ...state.imageRatings };
            shown.forEach((p) => {
              newRatings[p] = finalRating;
            });
            if (finalRating > 0) {
              return {
                imageRatings: newRatings,
                imageList: withFlag(state.imageList, shown, null, ImageFlag.Reject),
              };
            }
            return { imageRatings: newRatings };
          });
          return () => {
            setLibrary((state) => {
              const ratings = { ...state.imageRatings };
              for (const path of shown) {
                if (Object.hasOwn(previous.imageRatings, path)) ratings[path] = previous.imageRatings[path];
                else delete ratings[path];
              }
              return {
                imageRatings: ratings,
                imageList: restoreFlags(state.imageList, previous.imageList, shown),
              };
            });
          };
        }, shown),
      save: () => (stack ? stack.save(noteMembers, write) : write()),
      ...metadataWriteCallbacks(pathsToRate, exit),
      onPartlySaved: (failed) => change?.leaveOut(failed),
      onError: (err) => {
        change?.forget();
        reportUnsaved(noneSaved(pathsToRate, err), pathsToRate);
      },
    });
    change = recordMetadataChange(label, selectedPaths, exit.snapshot().metadata, undefined, stack?.complete);
  }, []);

  const handleSetFlag = useCallback((flag: ImageFlag | null, paths?: string[], options?: { exact?: boolean }) => {
    if (!guardOfflineCommand(Invokes.SetFlagForPaths)) return;
    const { expandedPaths, applyToStack } = readTargets(paths, options?.exact);
    if (expandedPaths.length === 0) return;

    const { setLibrary } = useLibraryStore.getState();
    const exit = trackMetadataExit(expandedPaths, { flag });
    const label = (count: number) => i18n.t('library.navigator.actions.flag', { count });
    const stack = applyToStack && mayMissMembers(expandedPaths) ? unlistedMembers(expandedPaths, { flag }) : null;
    const at = askedAt();
    let change: ReturnType<typeof recordMetadataChange> = null;
    const write = () =>
      invoke<UnsavedPhoto[]>(Invokes.SetFlagForPaths, {
        paths: expandedPaths,
        flag,
        ...(applyToStack ? { applyToStack: true } : {}),
      });
    const noteMembers = (members: StackMembers) => {
      exit.addMembers(members.before);
      if (change) change.add(members);
      else change = recordMetadataChange(label, expandedPaths, members.before, members.after, undefined, at);
    };
    enqueueLibraryMetadataWrite({
      paths: expandedPaths,
      values: { flag },
      apply: (shown) =>
        exit.capture(() => {
          const { imageList: previous } = useLibraryStore.getState();
          setLibrary((state) => ({
            imageList: withFlag(state.imageList, shown, flag),
          }));
          return () =>
            setLibrary((state) => ({
              imageList: restoreFlags(state.imageList, previous, shown),
            }));
        }, shown),
      save: () => (stack ? stack.save(noteMembers, write) : write()),
      ...metadataWriteCallbacks(expandedPaths, exit),
      onPartlySaved: (failed) => change?.leaveOut(failed),
      onError: (err) => {
        change?.forget();
        reportUnsaved(noneSaved(expandedPaths, err), expandedPaths);
      },
    });
    change = recordMetadataChange(label, expandedPaths, exit.snapshot().metadata, undefined, stack?.complete);
  }, []);

  const handleToggleFlag = useCallback(
    (flag: ImageFlag, paths?: string[]) => {
      const { selectedPaths } = readTargets(paths);
      if (selectedPaths.length === 0) return;

      const imageList = [...useLibraryStore.getState().imageList, ...photosMovedAway()];
      handleSetFlag(toggledFlag(getImageFlag(imageList, selectedPaths[0]), flag), selectedPaths);
    },
    [handleSetFlag],
  );

  const handleSetColorLabel = useCallback((color: string | null, paths?: string[]) => {
    if (!guardOfflineCommand(Invokes.SetColorLabelForPaths)) return;
    const { libraryActivePath, imageList, setLibrary } = useLibraryStore.getState();
    const selectedImage = photoEditorImage();

    const { selectedPaths, expandedPaths: pathsToUpdate } = readTargets(paths);
    if (selectedPaths.length === 0) return;

    const primaryPath = paths ? selectedPaths[0] : selectedImage?.path || libraryActivePath;
    const primaryImage = findImage([...imageList, ...photosMovedAway()], primaryPath);
    let currentColor = primaryImage?.label ?? null;
    if (primaryImage && primaryImage.tags) {
      const colorTag = primaryImage.tags.find((tag: string) => tag.startsWith('color:'));
      if (colorTag) currentColor = colorTag.substring(6);
    }
    const finalColor = color !== null && color === currentColor ? null : color;

    const exit = trackMetadataExit(pathsToUpdate, { color: finalColor });
    let change: ReturnType<typeof recordMetadataChange> = null;
    enqueueLibraryMetadataWrite({
      paths: pathsToUpdate,
      values: { color: finalColor },
      apply: (shown) =>
        exit.capture(() => {
          const pathSet = new Set(shown);
          const previous = new Map(
            useLibraryStore.getState().imageList.map(({ path, tags, label }) => [path, { tags, label }]),
          );
          setLibrary((state) => ({
            imageList: state.imageList.map((image) => {
              if (!pathSet.has(image.path)) return image;
              const tags = (image.tags ?? []).filter((tag) => !tag.startsWith('color:'));
              if (finalColor) tags.push(`color:${finalColor}`);
              return { ...image, tags, label: finalColor };
            }),
          }));
          return () =>
            setLibrary((state) => ({
              imageList: state.imageList.map((image) =>
                pathSet.has(image.path) ? { ...image, ...previous.get(image.path) } : image,
              ),
            }));
        }, shown),
      save: () => invoke<UnsavedPhoto[]>(Invokes.SetColorLabelForPaths, { paths: pathsToUpdate, color: finalColor }),
      ...metadataWriteCallbacks(pathsToUpdate, exit),
      onPartlySaved: (failed) => change?.leaveOut(failed),
      onError: (error) => {
        change?.forget();
        reportUnsaved(noneSaved(pathsToUpdate, error), pathsToUpdate);
      },
    });
    change = recordMetadataChange(
      (count) => i18n.t('library.navigator.actions.colorLabel', { count }),
      selectedPaths,
      exit.snapshot().metadata,
    );
  }, []);

  const handleTagsChanged = useCallback((changedPaths: string[], change: TagChange, failedPaths: string[] = []) => {
    if (!guardOfflineCommand(Invokes.AddTagForPaths)) return;
    const { imageList } = useLibraryStore.getState();
    const failed = new Set(failedPaths);
    const pathsToUpdate = expandShownGroups(imageList, changedPaths).filter((path) => !failed.has(path));
    if (pathsToUpdate.length === 0) return;
    const pathSet = new Set(pathsToUpdate);

    applyWithAutoAdvance(pathsToUpdate, () =>
      useLibraryStore.getState().setLibrary((state) => ({
        imageList: state.imageList.map((image) => {
          if (!pathSet.has(image.path)) return image;
          const tags = applyTagChange(image.tags, change);
          const keywords: KeywordPath[] = [];
          const from_ai: KeywordPath[] = [];
          for (const tag of tags ?? []) {
            if (tag.startsWith('color:')) continue;
            const user = tag.startsWith('user:');
            const path = (user ? tag.slice(5) : tag).split('|');
            if (!hasKeyword(keywords, path)) keywords.push(path);
            if (!user && !tags?.includes('user:' + tag)) from_ai.push(path);
          }
          return { ...image, tags, keywords, from_ai };
        }),
      })),
    );
  }, []);

  const handleUpdateExif = useCallback(async (paths: Array<string> | undefined, updates: Record<string, string>) => {
    if (!guardOfflineCommand(Invokes.UpdateExifFields)) return;
    const { multiSelectedPaths, setLibrary } = useLibraryStore.getState();
    const { selectedImage, setEditor } = useEditorStore.getState();

    const pathsToUpdate =
      paths && paths.length > 0
        ? paths
        : multiSelectedPaths.length > 0
          ? multiSelectedPaths
          : selectedImage
            ? [selectedImage.path]
            : [];
    if (pathsToUpdate.length === 0) return;

    const physicalPathsSet = new Set(pathsToUpdate.map((p) => p.split('?vc=')[0]));
    const physicalPathsArray = Array.from(physicalPathsSet);

    try {
      await trackSentValues(
        invoke(Invokes.UpdateExifFields, { paths: physicalPathsArray, updates }),
        physicalPathsArray,
      );

      setEditor((state) => {
        if (!state.selectedImage || !physicalPathsSet.has(state.selectedImage.path.split('?vc=')[0])) return state;
        return {
          selectedImage: {
            ...state.selectedImage,
            exif: { ...(state.selectedImage.exif || {}), ...updates },
          },
        };
      });

      // Keep the EXIF index and any EXIF carried by library entries in sync.
      const affectedPaths = new Set(physicalPathsArray);
      for (const image of useLibraryStore.getState().imageList) {
        if (physicalPathsSet.has(image.path.split('?vc=')[0])) affectedPaths.add(image.path);
      }
      reloadExif([...affectedPaths]);
      setLibrary((state) => {
        const exifByPath = { ...state.exifByPath };
        const imageList = state.imageList.map((img) => {
          if (!physicalPathsSet.has(img.path.split('?vc=')[0])) return img;
          exifByPath[img.path] = { ...(exifByPath[img.path] || img.exif || {}), ...updates };
          return { ...img, exif: { ...(img.exif || {}), ...updates } };
        });
        return { exifByPath, imageList };
      });

      pathsToUpdate.forEach((p) => {
        const cached = globalImageCache.get(p);
        if (cached && cached.selectedImage) {
          globalImageCache.set(p, {
            ...cached,
            selectedImage: {
              ...cached.selectedImage,
              exif: { ...(cached.selectedImage.exif || {}), ...updates },
            },
          });
        }
      });
    } catch (err) {
      toast.error(`Failed to update metadata: ${errorText(err)}`);
    }
  }, []);

  const handleClearSelection = useCallback(() => {
    const activeView = useUIStore.getState().activeView;
    const path = editorPhotoPath();

    if (activeView === 'editor' && path) {
      useLibraryStore.getState().setLibrary({
        multiSelectedPaths: [path],
        libraryActivePath: path,
        selectionAnchorPath: path,
      });
    } else {
      clearLibrarySelection();
    }
  }, []);

  const handleMultiSelectClick = useCallback(
    (
      path: string,
      event: Pick<MouseEvent, 'ctrlKey' | 'metaKey' | 'shiftKey'>,
      options: {
        onSimpleClick(p: string, isAlreadySelected: boolean): void;
        updateLibraryActivePath: boolean;
        shiftAnchor: string | null;
        visibleImagePaths?: string[];
      },
    ) => {
      const libraryState = useLibraryStore.getState();
      const { multiSelectedPaths, setLibrary } = libraryState;
      const { ctrlKey, metaKey, shiftKey } = event;
      const isCtrlPressed = ctrlKey || metaKey;
      const { shiftAnchor, onSimpleClick, updateLibraryActivePath } = options;

      const isAlreadySelected = multiSelectedPaths.includes(path);

      if (shiftKey && shiftAnchor) {
        // Ranges follow the rendered order and omit collapsed sections.
        const rangePaths = options.visibleImagePaths ?? computeCurrentSortedLibrary().map((image) => image.path);
        const anchorIndex = rangePaths.indexOf(shiftAnchor);
        const currentIndex = rangePaths.indexOf(path);

        if (currentIndex !== -1) {
          // If the old anchor is no longer visible (for example, its folder was
          // collapsed), treat this click as a one-item range and reset the anchor.
          const start = anchorIndex === -1 ? currentIndex : Math.min(anchorIndex, currentIndex);
          const end = anchorIndex === -1 ? currentIndex : Math.max(anchorIndex, currentIndex);
          const range = rangePaths.slice(start, end + 1);
          const baseSelection = isCtrlPressed ? multiSelectedPaths : [];
          const newSelection = Array.from(new Set([...baseSelection, ...range]));

          setLibrary({
            multiSelectedPaths: newSelection,
            selectionAnchorPath: path,
          });
          if (updateLibraryActivePath) setLibrary({ libraryActivePath: path });
        }
      } else if (isCtrlPressed) {
        const newSelection = new Set(multiSelectedPaths);
        if (newSelection.has(path)) newSelection.delete(path);
        else newSelection.add(path);

        const newSelectionArray = Array.from(newSelection);
        setLibrary({
          multiSelectedPaths: newSelectionArray,
          selectionAnchorPath: path,
        });

        if (updateLibraryActivePath) {
          if (newSelectionArray.includes(path)) setLibrary({ libraryActivePath: path });
          else if (newSelectionArray.length > 0)
            setLibrary({
              libraryActivePath: newSelectionArray[newSelectionArray.length - 1],
            });
          else setLibrary({ libraryActivePath: null });
        }
      } else {
        onSimpleClick(path, isAlreadySelected);
      }
    },
    [],
  );

  const handleLibraryImageSingleClick = useCallback(
    (path: string, event: Pick<MouseEvent, 'ctrlKey' | 'metaKey' | 'shiftKey'>, visibleImagePaths?: string[]) => {
      const { selectionAnchorPath, libraryActivePath, setLibrary } = useLibraryStore.getState();
      if (!event.shiftKey && !event.ctrlKey && !event.metaKey && paintKeyword(path)) return;
      handleMultiSelectClick(path, event, {
        shiftAnchor: selectionAnchorPath ?? libraryActivePath,
        updateLibraryActivePath: true,
        visibleImagePaths,
        onSimpleClick: (p: string, isAlreadySelected: boolean) => {
          if (isAlreadySelected) {
            setLibrary({ libraryActivePath: p, selectionAnchorPath: p });
          } else {
            setLibrary({
              multiSelectedPaths: [p],
              libraryActivePath: p,
              selectionAnchorPath: p,
            });
          }
          if (handleImageSelect) {
            handleImageSelect(p, false);
          }
        },
      });
    },
    [handleMultiSelectClick, handleImageSelect],
  );

  const handleImageClick = useCallback(
    (path: string, event: Pick<MouseEvent, 'ctrlKey' | 'metaKey' | 'shiftKey'>, visibleImagePaths?: string[]) => {
      const { selectionAnchorPath, libraryActivePath, setLibrary } = useLibraryStore.getState();
      const { selectedImage, referenceView, dispatchReferenceView } = useEditorStore.getState();
      const editorPath = editorPhotoPath();

      if (selectedImage && referenceView.isChooserOpen) {
        if (isReferenceCandidate(referenceView, path, selectedImage.path)) {
          dispatchReferenceView({
            image: { label: getReferenceLabel(path), path },
            type: 'set-reference',
          });
        }
        return;
      }

      if (!event.shiftKey && !event.ctrlKey && !event.metaKey && paintKeyword(path)) return;
      handleMultiSelectClick(path, event, {
        shiftAnchor: selectionAnchorPath ?? editorPath ?? libraryActivePath,
        updateLibraryActivePath: !editorPath,
        visibleImagePaths,
        onSimpleClick: (p: string, isAlreadySelected: boolean) => {
          if (!isAlreadySelected) {
            setLibrary({ multiSelectedPaths: [p] });
          }
          if (handleImageSelect) handleImageSelect(p);
          setLibrary({ selectionAnchorPath: p });
        },
      });
    },
    [handleMultiSelectClick, handleImageSelect],
  );

  const refreshAllFolderTrees = useCallback(async () => {
    const { rootPaths, expandedFolders, setLibrary } = useLibraryStore.getState();
    const { appSettings } = useSettingsStore.getState();

    const showImageCounts = appSettings?.enableFolderImageCounts ?? false;
    const pinnedFolders = appSettings?.pinnedFolders || [];
    const expandedArray = Array.from(expandedFolders);

    try {
      const updates: { folderTrees?: FolderNode[]; pinnedFolderTrees?: FolderNode[] } = {};

      if (rootPaths && rootPaths.length > 0) {
        const treesData = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
          paths: rootPaths,
          expandedFolders: expandedArray,
          showImageCounts,
        });
        updates.folderTrees = treesData;
      } else {
        updates.folderTrees = [];
      }

      if (pinnedFolders && pinnedFolders.length > 0) {
        const pinnedTreesData = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
          paths: pinnedFolders,
          expandedFolders: expandedArray,
          showImageCounts,
        });
        updates.pinnedFolderTrees = pinnedTreesData;
      } else {
        updates.pinnedFolderTrees = [];
      }

      if (Object.keys(updates).length > 0) {
        setLibrary(updates);
      }
    } catch (err) {
      console.error('Failed to refresh folder trees:', err);
    }
  }, []);

  const handleTogglePinFolder = useCallback(async (path: string) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    const { expandedFolders, setLibrary } = useLibraryStore.getState();
    if (!appSettings) return;

    const currentPins = appSettings.pinnedFolders || [];
    const isPinned = currentPins.includes(path);
    const newPins = isPinned
      ? currentPins.filter((p: string) => p !== path)
      : [...currentPins, path].sort((a, b) => a.localeCompare(b));

    handleSettingsChange({ ...appSettings, pinnedFolders: newPins });

    try {
      const trees = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
        paths: newPins,
        expandedFolders: Array.from(expandedFolders),
        showImageCounts: appSettings.enableFolderImageCounts ?? false,
      });
      setLibrary({ pinnedFolderTrees: trees });
    } catch (err) {
      toast.error(`Failed to refresh pinned folders: ${err}`);
    }
  }, []);

  const handleCreateAlbumItem = useCallback(async (name: string, type: 'album' | 'group') => {
    const { albumActionTarget: target } = useUIStore.getState();
    const { albumTree } = useLibraryStore.getState();
    const item = target ? findAlbumItem(albumTree, target) : null;
    const parent = item && item.type !== 'group' ? (albumParentId(albumTree, item.id) ?? null) : target;
    await createAlbum(parent, name, type);
  }, []);

  const handleRenameAlbumItem = useCallback(async (newName: string) => {
    const { albumActionTarget } = useUIStore.getState();
    if (albumActionTarget) await renameAlbum(albumActionTarget, newName);
  }, []);

  const waiting = useMemo(
    () => ({
      handleRate: afterValues(handleRate, undefined, givenRating),
      handleSetFlag: afterValues(handleSetFlag, undefined, givenFlag),
      handleToggleFlag: afterValues(handleToggleFlag, undefined, givenToggledFlag),
      handleSetColorLabel: afterValues(
        handleSetColorLabel,
        () => photoEditorImage()?.path || useLibraryStore.getState().libraryActivePath,
      ),
    }),
    [handleRate, handleSetFlag, handleToggleFlag, handleSetColorLabel],
  );

  return {
    handleKeywordsChanged: (paths: string[], change: KeywordChange) =>
      editKeywords(resolveTargetPaths(paths).expandedPaths, change),
    ...waiting,
    handleTagsChanged,
    handleUpdateExif,
    handleClearSelection,
    handleLibraryImageSingleClick,
    handleImageClick,
    refreshAllFolderTrees,
    handleTogglePinFolder,
    handleCreateAlbumItem,
    handleRenameAlbumItem,
  };
}

export interface KeywordWrite {
  paths: string[];
  change: KeywordChange;
  fromAi?: boolean;
}

const resolveChange = (change: KeywordChange): KeywordChange => {
  if (!change.add?.length) return change;
  const { flatKeywords } = useOrganizeStore.getState();
  return { ...change, add: change.add.map((path) => resolveKeyword(flatKeywords, path)) };
};

const sendKeywords = ({ paths, change, fromAi }: KeywordWrite) =>
  change.add?.length
    ? invoke<UnsavedPhoto[]>(Invokes.AddKeywordsForPaths, { paths, keywords: change.add, fromAi })
    : invoke<UnsavedPhoto[]>(Invokes.RemoveKeywordsForPaths, { paths, keywords: change.remove });

const revertKeywordWrites = (written: KeywordWrite[], images: Map<string, ImageFile>): KeywordWrite[] =>
  [...written].reverse().flatMap(({ paths, change }) => {
    const known = paths.filter((path) => images.has(path));
    const had = (path: string, keyword: KeywordPath) => hasKeyword(keywordsOf(images.get(path)), keyword);
    const fromAi = (path: string, keyword: KeywordPath) => hasKeyword(images.get(path)?.from_ai ?? [], keyword);
    return [
      ...(change.add ?? []).map((keyword) => ({
        paths: known.filter((path) => !had(path, keyword)),
        change: { remove: [keyword] },
      })),
      ...(change.remove ?? []).flatMap((keyword) => [
        { paths: known.filter((path) => had(path, keyword) && !fromAi(path, keyword)), change: { add: [keyword] } },
        { paths: known.filter((path) => fromAi(path, keyword)), change: { add: [keyword] }, fromAi: true },
      ]),
    ];
  });

const sendCommands = async (commands: KeywordWrite[], images: Map<string, ImageFile>, unchanged: UnsavedPhoto[]) => {
  const written: KeywordWrite[] = [];
  const failed: UnsavedPhoto[] = [];
  const all = commands.flatMap(({ paths }) => paths);
  for (const wantedCommand of commands) {
    const command = { ...wantedCommand, paths: withoutUnsaved(wantedCommand.paths, failed) };
    if (command.paths.length === 0) continue;
    try {
      const unsaved = (await sendKeywords(command)) ?? [];
      failed.push(...unsaved);
      written.push({ ...command, paths: withoutUnsaved(command.paths, unsaved) });
    } catch (err) {
      // Other photos than before: those keep what was written.
      const before = new Set(written.flatMap(({ paths }) => paths));
      if (!command.paths.some((path) => before.has(path))) {
        failed.push(...noneSaved(command.paths, err));
        continue;
      }
      noteLibraryWriteFailure();
      reportUnsaved(noneSaved(all, err), all);
      for (const undo of revertKeywordWrites(written, images).filter((write) => write.paths.length > 0)) {
        await sendKeywords(undo).catch((undoErr) => console.error('Failed to revert keywords:', undoErr));
      }
      return false;
    }
  }
  if (failed.length > 0) noteLibraryWriteFailure();
  reportUnsaved(failed, all);
  if (written.length === 0) return false;

  const changes = new Map<string, KeywordWrite[]>();
  written.forEach((write) => write.paths.forEach((path) => changes.set(path, [...(changes.get(path) ?? []), write])));
  unchanged.push(...failed.filter(({ path }) => !changes.has(path)));
  applyWithAutoAdvance([...changes.keys()], () =>
    useLibraryStore.getState().setLibrary((state) => ({
      imageList: state.imageList.map((image) =>
        (changes.get(image.path) ?? []).reduce((next, { change, fromAi }) => {
          const updated = applyKeywordChange(
            { ...next, keywords: next.keywords ?? [], from_ai: next.from_ai ?? [] },
            change,
          );
          const existing = new Set((next.keywords ?? []).map(keywordKey));
          const added = (change.add ?? []).filter((keyword) => !existing.has(keywordKey(keyword)));
          const ai = fromAi ? [...updated.from_ai, ...added] : updated.from_ai;
          const tags = updated.keywords.map((path) => (hasKeyword(ai, path) ? '' : 'user:') + path.join('|'));
          if (updated.label) tags.push('color:' + updated.label);
          return { ...updated, from_ai: ai, tags: tags.length ? tags : null };
        }, image),
      ),
    })),
  );
  return true;
};

const writeKeywordsNow = async (wanted: KeywordWrite[], unchanged: UnsavedPhoto[]) => {
  const left = new Set(await photosLeft(wanted.flatMap(({ paths }) => paths)));
  if (left.size === 0) return NOTHING_STEPPED;
  const writes = wanted.map((write) => ({ ...write, paths: write.paths.filter((path) => left.has(path)) }));
  // For the edit that has these names, a rename waits: it must go on.
  if (!areNamesTaken([...left]) && !(await valuesRead([...left]))) return false;
  const images = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const commands = writes.flatMap(({ paths, change: requested, fromAi }): KeywordWrite[] => {
    const change = resolveChange(requested);
    return paths.length === 0
      ? []
      : [
          ...(change.add?.length ? [{ paths, change: { add: change.add }, fromAi }] : []),
          ...(change.remove?.length ? [{ paths, change: { remove: change.remove } }] : []),
        ];
  });
  return sendValues(() => sendCommands(commands, images, unchanged), [...left]);
};

/** Adds the photos that got none of their keywords to `unchanged`. */
export const writeKeywordBatch = (wanted: KeywordWrite[], unchanged: UnsavedPhoto[] = []) =>
  trackKeywordWrite(writeKeywordsNow(wanted, unchanged));

export const writeKeywords = (paths: string[], change: KeywordChange) => writeKeywordBatch([{ paths, change }]);

const keywordEdit = (paths: string[], requested: KeywordChange, images: Map<string, ImageFile>) => {
  const change = resolveChange(requested);
  const has = (path: string, keyword: KeywordPath) => hasKeyword(keywordsOf(images.get(path)), keyword);
  const fromAi = (path: string, keyword: KeywordPath) => hasKeyword(images.get(path)?.from_ai ?? [], keyword);
  const apply: KeywordWrite[] = [];
  const revert: KeywordWrite[] = [];
  for (const keyword of change.add ?? []) {
    const targets = paths.filter((path) => !has(path, keyword));
    apply.push({ paths: targets, change: { add: [keyword] } });
    revert.push({ paths: targets.filter((path) => images.has(path)), change: { remove: [keyword] } });
  }
  for (const keyword of change.remove ?? []) {
    const holders = paths.filter((path) => has(path, keyword));
    apply.push({ paths: holders, change: { remove: [keyword] } });
    revert.push(
      { paths: holders.filter((path) => !fromAi(path, keyword)), change: { add: [keyword] } },
      { paths: holders.filter((path) => fromAi(path, keyword)), change: { add: [keyword] }, fromAi: true },
    );
  }
  const changed = apply.filter((write) => write.paths.length > 0);
  return { apply: changed, revert };
};

/** `wanted` can be made from the photos in `paths`, as they are once no rename or move of them runs. */
export const editKeywords = (
  paths: string[],
  wanted: KeywordChange | ((photos: ImageFile[]) => KeywordChange),
  notify = false,
  at = askedAt(),
) => inValueOrder(at, (edit) => editKeywordsInTurn(paths, wanted, notify, edit));

const editKeywordsInTurn = async (
  paths: string[],
  wanted: KeywordChange | ((photos: ImageFile[]) => KeywordChange),
  notify: boolean,
  edit: ValueEdit,
) => {
  const isAllowed = ({ add }: KeywordChange) =>
    guardOfflineCommand((add?.length ?? 0) > 0 ? Invokes.AddKeywordsForPaths : Invokes.RemoveKeywordsForPaths);
  if (typeof wanted !== 'function' && !isAllowed(wanted)) return false;
  const expanded = expandShownGroups(useLibraryStore.getState().imageList, paths);
  const known = await readAfterRenames(expanded, edit);
  if (!known) return false;
  const given = new Set(paths);
  const photos = () =>
    expanded.flatMap((path, index) => (given.has(path) ? (known.images.get(known.names[index]) ?? []) : []));
  const change = typeof wanted === 'function' ? wanted(photos()) : wanted;
  if (typeof wanted === 'function' && !isAllowed(change)) return false;
  const { apply, revert } = keywordEdit(known.paths, change, known.images);
  if (apply.length === 0) return true;
  const isAdd = (change.add?.length ?? 0) > 0;
  const name = nameList((isAdd ? change.add! : (change.remove ?? [])).map(keywordLeaf));
  const step = savedPhotosStep(apply, revert, writeKeywordBatch);
  const counted = (key: ParseKeys) => () => i18n.t(key, { count: step.paths().length, name }) as string;
  return undoable(
    counted(isAdd ? 'library.navigator.actions.assignKeyword' : 'library.keywording.undo.remove'),
    step.apply,
    step.revert,
    {
      at: edit.at,
      passesOn: true,
      countGone: goneFrom(step.paths),
      message: notify
        ? counted(isAdd ? 'library.keywording.undo.added' : 'library.keywording.undo.removed')
        : undefined,
    },
  );
};
