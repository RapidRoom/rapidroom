import { createElement } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import UndoToast from '../../components/ui/UndoToast';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { followProjectRename, photoEditorImage } from '../../store/videoIntegration';
import { Invokes } from '../../types/invokes';
import { refreshAlbumTree } from '../albums';
import { pathMapper, type RenameOptions, type RenameOutcome } from '../batchRename';
import { holdEditorSaves } from '../editorAutosave';
import { dropFilterExitUndo, noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import { globalImageCache } from '../ImageLRUCache';
import { nextLibraryUndo, recordLibraryChange, undoLibraryChange, whileUndoWaits } from '../libraryUndo';
import type { LibraryChange } from '../libraryUndo';
import { photoKey, photoStamps, settleStep, type LeftPhoto } from './leftPhotos';

// #938: renames as Library undo steps. Taking a rename back is itself a rename, in the backend too
// (rapidroom_rename_undo.rs), so undo and redo are the same operation. Undo runs strictly in order:
// once a rename is taken back, the steps before it find their photos under the names they know.

const isPhoto = ({ to }: { to: string }) => !to.includes('?vc=');

const photoCount = ({ images }: RenameOutcome) => new Set(images.filter(isPhoto).map(({ to }) => photoKey(to))).size;

const followRename = async (outcome: RenameOutcome) => {
  if (outcome.images.length === 0) return;
  const mapPath = pathMapper(outcome);
  const oldPaths = outcome.images.map(({ from }) => from);
  const movedImages = new Set(oldPaths);
  dropFilterExitUndo();
  noteGonePhotos(oldPaths);
  noteNewPhotos(outcome.images.map(({ to }) => to));
  const { libraryActivePath, multiSelectedPaths, setLibrary } = useLibraryStore.getState();

  useProcessStore.getState().setProcess((state) => {
    const thumbnails = { ...state.thumbnails };
    const mediumThumbnails = { ...state.mediumThumbnails };
    movedImages.forEach((path) => {
      delete thumbnails[path];
      delete mediumThumbnails[path];
    });
    return { thumbnails, mediumThumbnails };
  });

  await refreshAlbumTree();
  await useUIStore.getState().libraryRefreshHandler?.();

  setLibrary({
    libraryActivePath: libraryActivePath ? mapPath(libraryActivePath) : null,
    multiSelectedPaths: multiSelectedPaths.map(mapPath),
  });
  const { selectedImage } = useEditorStore.getState();
  const { activeView, imageSelectHandler } = useUIStore.getState();
  if (selectedImage && movedImages.has(selectedImage.path)) {
    // Renaming from the library must not open the editor.
    await imageSelectHandler?.(mapPath(selectedImage.path), activeView === 'editor');
  }
  globalImageCache.deleteWhere((path) => movedImages.has(path));
};

/** Without `paths`, the edits of all photos wait until the rename is done. */
const carryOut = async (paths: string[] | undefined, rename: () => Promise<RenameOutcome>) => {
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
    await followRename(outcome);
    return outcome;
  } finally {
    release(follow);
  }
};

/** Renames that the rename dialog's own undo would take back. */
const forward = new WeakSet<LibraryChange>();

const recordRename = (outcome: RenameOutcome, isForward = true) => {
  let done = outcome;
  let stamps = photoStamps(done.images.filter(isPhoto).map(({ to }) => to));
  const takeBack = async (isUndo: boolean) => {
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
    undo: () => takeBack(true),
    redo: () => takeBack(false),
  };
  if (isForward) forward.add(change);
  recordLibraryChange(change);
  return change;
};

/**
 * Takes back the last rename, also one from an earlier session. When it is not the newest step, this
 * is a step of its own, so that the order of the others stays right.
 */
export const undoLastRename = async () => {
  const newest = nextLibraryUndo();
  if (newest && forward.has(newest)) return undoLibraryChange(newest);
  try {
    await whileUndoWaits(async () => {
      const outcome = await carryOut(undefined, () => invoke(Invokes.UndoLastRename));
      if (outcome.images.length > 0) recordRename(outcome, false);
    });
    toast.success(i18n.t('modals.renameFile.undone'));
  } catch (err) {
    toast.error(i18n.t('modals.renameFile.undoFailed', { err }));
  }
};

export const renamePhotos = async (paths: string[], nameTemplate: string, options: RenameOptions) => {
  try {
    await whileUndoWaits(async () => {
      const outcome = await carryOut(paths, () =>
        invoke<RenameOutcome>(Invokes.RenameFiles, { nameTemplate, options, paths }),
      );
      if (outcome.images.length > 0) recordRename(outcome);
      toast.success(({ closeToast }) =>
        createElement(UndoToast, {
          closeToast,
          message: i18n.t('modals.renameFile.renamed', { count: outcome.files.length }),
          onUndo: () => void undoLastRename(),
          undoLabel: i18n.t('modals.renameFile.undo'),
        }),
      );
    });
  } catch (err) {
    toast.error(`Failed to rename files: ${err}`);
  }
};
