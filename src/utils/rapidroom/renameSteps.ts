import { createElement } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import UndoToast from '../../components/ui/UndoToast';
import { requestedImagePath } from '../../hooks/useRapidRoomNavigation';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { followReviewPaths } from '../../store/useReviewStore';
import { useUIStore } from '../../store/useUIStore';
import { followProjectRename, photoEditorImage } from '../../store/videoIntegration';
import { Invokes } from '../../types/invokes';
import { refreshAlbumTree } from '../albums';
import { moveSyncSources } from '../autoSyncBatch';
import { pathMapper, type RenameOptions, type RenameOutcome } from '../batchRename';
import { holdEditorSaves } from '../editorAutosave';
import { dropFilterExitUndo, noteGonePhotos, noteNewPhotos, waitForMove } from '../filterExitUndo';
import { globalImageCache } from '../ImageLRUCache';
import {
  nextLibraryUndo,
  recordLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
  whileUndoWaits,
} from '../libraryUndo';
import type { LibraryChange } from '../libraryUndo';
import { forgetNames } from '../thumbnails';
import { photoKey, photoStamps, settleStep, type LeftPhoto } from './leftPhotos';
import { holdRatings, newestValueEdit, noteNewNames } from './pendingValues';

// #938: renames as Library undo steps. Taking a rename back is itself a rename, in the backend too
// (rapidroom_rename_undo.rs), so undo and redo are the same operation. Undo runs strictly in order:
// once a rename is taken back, the steps before it find their photos under the names they know.

const isPhoto = ({ to }: { to: string }) => !to.includes('?vc=');

const photoCount = ({ images }: RenameOutcome) => new Set(images.filter(isPhoto).map(({ to }) => photoKey(to))).size;

/** Without sidecars and virtual copies, which come along. */
const originalCount = ({ images }: RenameOutcome) => images.filter(isPhoto).length;

/** Runs `follow` as soon as the list has the new names; it can still sort by their EXIF data after that. */
const refreshList = async (images: RenameOutcome['images'], follow: () => Promise<void>) => {
  const oldPaths = new Set(images.map(({ from }) => from));
  const added = new Set(images.map(({ to }) => to).filter((path) => !oldPaths.has(path)));
  // Another refresh can have listed them already.
  let followed = useLibraryStore.getState().imageList.some(({ path }) => added.has(path)) ? follow() : undefined;
  const stopWatching = useLibraryStore.subscribe(({ imageList }, { imageList: before }) => {
    if (followed || imageList === before) return;
    // Photos that only swapped names: the list was read again.
    const isReadAgain = () => !added.size && !imageList.some((image) => before.includes(image));
    if (imageList.some(({ path }) => added.has(path)) || isReadAgain()) followed = follow();
  });
  try {
    await refreshAlbumTree();
    await useUIStore.getState().libraryRefreshHandler?.();
  } finally {
    stopWatching();
    await (followed ?? follow());
  }
};

/** `release` lets the edits that waited go to the new names, once the list and the Editor have them. */
const followRename = async (outcome: RenameOutcome, release: Awaited<ReturnType<typeof holdEditorSaves>>) => {
  if (outcome.images.length === 0) return;
  const mapPath = pathMapper(outcome);
  const named = outcome.images.map(({ to }) => to);
  const oldPaths = outcome.images.map(({ from }) => from);
  const movedImages = new Set(oldPaths);
  moveSyncSources(mapPath);
  followReviewPaths(mapPath);
  dropFilterExitUndo();
  noteGonePhotos(oldPaths);
  noteNewPhotos(named);

  forgetNames(outcome.images.flatMap(({ from, to }) => [from, to]));
  const switchEditor = async () => {
    const { selectedImage } = useEditorStore.getState();
    const { activeView, imageSelectHandler } = useUIStore.getState();
    const clicked = requestedImagePath();
    // Clicked under its old name, and still opening.
    const isOpening =
      clicked &&
      (selectedImage || activeView === 'editor') &&
      useLibraryStore.getState().libraryActivePath === mapPath(clicked);
    const path = [isOpening && clicked, selectedImage?.path].find((open) => open && movedImages.has(open));
    // Its old name is another photo's now: that one, when chosen, would pass for the open photo and get its edits.
    if (
      selectedImage &&
      movedImages.has(selectedImage.path) &&
      outcome.images.some(({ to }) => to === selectedImage.path)
    ) {
      useEditorStore.getState().setEditor({ selectedImage: null });
    }
    // These names can have belonged to other photos.
    outcome.images.forEach(({ from, to }) => [from, to].forEach((path) => globalImageCache.delete(path)));
    // Renaming from the library must not open the editor.
    if (path) await imageSelectHandler?.(mapPath(path), activeView === 'editor');
    // Opening it puts the photo into the cache under its old name.
    globalImageCache.deleteWhere((path) => movedImages.has(path));
  };
  await refreshList(outcome.images, async () => {
    noteNewNames(mapPath, named);
    release.giveNames(mapPath, named);
    const { libraryActivePath, multiSelectedPaths, setLibrary } = useLibraryStore.getState();
    setLibrary({
      libraryActivePath: libraryActivePath ? mapPath(libraryActivePath) : null,
      multiSelectedPaths: multiSelectedPaths.map(mapPath),
    });
    // The files that are cut or copied, and those of a rename dialog that is open.
    useProcessStore.setState(({ copiedFilePaths }) => ({ copiedFilePaths: copiedFilePaths.map(mapPath) }));
    useUIStore.setState(({ renameTargetPaths }) => ({ renameTargetPaths: renameTargetPaths.map(mapPath) }));
    await switchEditor();
    release(mapPath, named);
  });
  // A photo can have been opened under a name that is gone while the list was read.
  const open = useEditorStore.getState().selectedImage?.path;
  if (open && !outcome.images.some(({ to }) => to === open)) await switchEditor();
};

/** Without `paths`, the edits of all photos wait until the rename is done. */
const renameWithEdits = async (paths: string[] | undefined, rename: () => Promise<RenameOutcome>) => {
  const release = await holdEditorSaves(photoEditorImage(), paths);
  let follow = (path: string) => path;
  try {
    let outcome: RenameOutcome = { files: [], images: [] };
    await followProjectRename(paths ?? [], async () => {
      outcome = await rename();
      const byFrom = new Map(outcome.files.map((file) => [file.from, file.to]));
      return (paths ?? []).map((path) => byFrom.get(path) ?? path);
    });
    follow = pathMapper(outcome);
    await followRename(outcome, release);
    return outcome;
  } finally {
    release(follow);
  }
};

const carryOut = (...args: Parameters<typeof renameWithEdits>) => waitForMove(holdRatings(renameWithEdits(...args)));

/** Renames that the rename dialog's own undo would take back. */
const forward = new WeakSet<LibraryChange>();

export const recordRename = (outcome: RenameOutcome, at?: number, isForward = true) => {
  let done = outcome;
  let areNamesFree = false;
  let stamps = photoStamps(done.images.filter(isPhoto).map(({ to }) => to));
  const takeBack = async (isUndo: boolean) => {
    // Not known if the backend gives an error.
    areNamesFree = false;
    const known = await stamps;
    let left: LeftPhoto[] = [];
    const back = await carryOut(
      done.images.map(({ to }) => to),
      async () => {
        const taken = await invoke<{ outcome: RenameOutcome; left: LeftPhoto[] }>(Invokes.TakeBackRename, {
          renamed: done,
          stamps: known,
          undo: isUndo === isForward,
        });
        left = taken.left;
        return taken.outcome;
      },
    );
    areNamesFree = !left.some((photo) => photo.isNameTaken);
    const result = settleStep(photoCount(back), left, isUndo);
    if (result === false) {
      const gone = new Set([...back.files, ...back.images].map(({ from }) => from));
      const stays = ({ to }: { to: string }) => !gone.has(to);
      done = { files: done.files.filter(stays), images: done.images.filter(stays) };
    } else {
      done = back;
      stamps = photoStamps(done.images.filter(isPhoto).map(({ to }) => to));
    }
    return result;
  };
  const change: LibraryChange = {
    get label() {
      return i18n.t('library.renameSteps.rename', { count: photoCount(done) });
    },
    movesFiles: true,
    leavesNamesFree: () => areNamesFree,
    // From the press on: what is given while the files are still looked at waits for the old names too.
    undo: () => holdRatings(takeBack(true)),
    redo: () => holdRatings(takeBack(false)),
  };
  if (isForward) forward.add(change);
  recordLibraryChange(change, at);
  return change;
};

/**
 * Takes back the last rename, also one from an earlier session. When it is not the newest step, this
 * is a step of its own, so that the order of the others stays right.
 */
export const undoLastRename = async () => {
  const newest = nextLibraryUndo();
  // A keyword that is being written to a renamed photo will be the newest step.
  if (newest && forward.has(newest) && !newestValueEdit()?.names) return undoLibraryChange(newest);
  try {
    await whileUndoWaits(async (at) => {
      const outcome = await carryOut(undefined, () => invoke(Invokes.UndoLastRename));
      if (outcome.images.length > 0) recordRename(outcome, at, false);
    });
    toast.success(i18n.t('modals.renameFile.undone'));
  } catch (err) {
    toast.error(i18n.t('modals.renameFile.undoFailed', { err }));
  }
};

/** For the message of one rename: does nothing once that is undone or a newer one came, so it never takes back another. */
const undoThisRename = async (rename: LibraryChange | null) => {
  const renames = useLibraryHistory.getState().past.filter(({ change }) => forward.has(change));
  if (rename && renames.at(-1)?.change === rename) await undoLastRename();
};

export const renamePhotos = async (chosen: string[], nameTemplate: string, options: RenameOptions) => {
  try {
    await whileUndoWaits(async (at, now) => {
      // One that was deleted can have given its name to another of them.
      const paths = [...new Set(chosen.map(now))];
      const outcome = await carryOut(paths, () =>
        invoke<RenameOutcome>(Invokes.RenameFiles, { nameTemplate, options, paths }),
      );
      const step = outcome.images.length > 0 ? recordRename(outcome, at) : null;
      toast.success(({ closeToast }) =>
        createElement(UndoToast, {
          closeToast,
          message: i18n.t('modals.renameFile.renamed', { count: originalCount(outcome) }),
          onUndo: () => void undoThisRename(step),
          undoLabel: i18n.t('modals.renameFile.undo'),
        }),
      );
    });
  } catch (err) {
    toast.error(`Failed to rename files: ${err}`);
  }
};
