import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useLibraryStore } from '../../store/useLibraryStore';
import { followProjectMove } from '../../store/videoIntegration';
import { Invokes } from '../../types/invokes';
import type { DateFolderMovePreview } from '../dateFolderMoves';
import { coversPhotos } from '../editorAutosave';
import { trackPhotoMove } from '../filterExitUndo';
import { isPathWithin, parentFolder, refreshFolders, samePath, sendBack } from '../libraryOps';
import { forgetUndoneChanges, recordLibraryChange, type LibraryChange } from '../libraryUndo';
import { RENAMED } from '../photoWriteQueue';
import { photoKey, photoStamps, settleStep, type LeftPhoto, type PhotoStamps } from './leftPhotos';
import { moveWithEdits } from './moveWithEdits';
import { holdRatings } from './pendingValues';

// #938: "Move photos to date folders" as a Library undo step.

export interface DateMove {
  moved: Record<string, string>;
  error?: string | null;
  merged?: Record<string, unknown>;
}

export const photosOf = (preview: DateFolderMovePreview) => preview.moves.flatMap((planned) => planned.photos);

export const moveByDate = (preview: DateFolderMovePreview, roots: string[]): Promise<DateMove> => {
  const move = () => invoke<DateMove>(Invokes.MovePhotosToDateFolders, { preview, roots, confirmed: true });
  const photos = photosOf(preview);
  // The open video project goes along too (#1304).
  return trackPhotoMove(followProjectMove(photos, () => moveWithEdits(photos, move, ({ moved }) => moved)));
};

/** The same moves for the names that the photos have by now, after a rename. Throws if they would go elsewhere. */
export const planAgain = async (
  preview: DateFolderMovePreview,
  roots: string[],
  now: (paths: string[]) => string[],
): Promise<DateFolderMovePreview> => {
  const photos = photosOf(preview);
  const paths = now(photos);
  if (paths.every((path, index) => path === photos[index])) return preview;
  const plan = await invoke<DateFolderMovePreview>(Invokes.PreviewDateFolderMoves, { paths, roots });
  const folders = ({ moves }: DateFolderMovePreview, names: (paths: string[]) => string[]) =>
    moves.flatMap((move) => names(move.photos).map((path) => `${path}\n${move.destination}`)).sort();
  if (folders(plan, (same) => same).join('\n') !== folders(preview, now).join('\n')) throw new Error(RENAMED);
  return plan;
};

export const recordDateMove = (
  first: DateFolderMovePreview,
  roots: string[],
  { moved, merged = {} }: DateMove,
  at?: number,
) => {
  let moves = moved;
  let notes = merged;
  let created = first.foldersToCreate;
  let areNamesFree = false;
  let stamps = photoStamps(Object.values(moves));

  /** The photos that can't go back. Half of a RAW+JPEG pair holds back the other half. */
  const findLeft = async (known: PhotoStamps) => {
    const read = (paths: string[]) => invoke<PhotoStamps>(Invokes.PhotoStamps, { paths });
    const [now, taken] = [await read(Object.values(moves)), await read(Object.keys(moves))];
    const left = Object.entries(moves).flatMap(([original, path]): LeftPhoto[] => {
      const isNameTaken = original in taken;
      const isChanged = path in known && JSON.stringify(known[path]) !== JSON.stringify(now[path]);
      const reason = !(path in now) ? 'gone' : isChanged ? 'changed' : isNameTaken ? 'taken' : null;
      return reason ? [{ path, reason, isNameTaken }] : [];
    });
    const held = new Set(left.filter(({ reason }) => reason !== 'gone').map(({ path }) => photoKey(path)));
    const gone = new Set(left.filter(({ reason }) => reason === 'gone').map(({ path }) => path));
    return { left, stays: (path: string) => gone.has(path) || held.has(photoKey(path)) };
  };

  const undo = async () => {
    areNamesFree = false;
    const { left, stays } = await findLeft(await stamps);
    const free = Object.entries(moves).filter(([, path]) => !stays(path));
    const back = await sendBack(free, notes);
    const refused = free.filter(([, path]) => !back.has(path));
    areNamesFree = refused.length === 0 && !left.some((photo) => photo.isNameTaken);
    const removed = await invoke<string[]>(Invokes.RemoveEmptyFolders, { folders: created }).catch(() => []);
    const { currentFolderPath, setLibrary } = useLibraryStore.getState();
    if (currentFolderPath && removed.some((folder) => isPathWithin(currentFolderPath, folder)))
      setLibrary({ currentFolderPath: parentFolder(Object.keys(moves)[0]) });
    const settled = settleStep(back.size, left, true);
    if (refused.length > 0) forgetUndoneChanges();
    const result = refused.length > 0 ? false : settled;
    if (result === false) moves = Object.fromEntries(Object.entries(moves).filter(([, path]) => !back.has(path)));
    else moves = Object.fromEntries(free);
    await refreshFolders();
    return result;
  };

  const redo = async () => {
    const wanted = Object.entries(moves);
    const plan = (paths: string[]) => invoke<DateFolderMovePreview>(Invokes.PreviewDateFolderMoves, { paths, roots });
    let preview = await plan(wanted.map(([original]) => original));
    const planned = new Map(preview.moves.flatMap((move) => move.photos.map((photo) => [photo, move.destination])));
    // A photo can have got another date or a rival in its date folder meanwhile.
    const left = wanted.filter(([original, path]) => !samePath(planned.get(original) ?? '', parentFolder(path)));
    if (left.length > 0) {
      const paths = wanted.filter((move) => !left.includes(move)).map(([original]) => original);
      preview = paths.length > 0 ? await plan(paths) : { ...preview, moves: [] };
    }
    const outcome: DateMove = preview.moves.length > 0 ? await moveByDate(preview, roots) : { moved: {} };
    if (outcome.error && Object.keys(outcome.moved).length === 0) throw outcome.error;
    const isTaken = (path: string) =>
      preview.skipped.some((skip) => skip.source === path && skip.reason === 'nameTaken');
    if (outcome.error) toast.error(i18n.t('dateMoves.failed', { error: outcome.error }));
    const count = Object.keys(outcome.moved).length;
    if (count < wanted.length) forgetUndoneChanges();
    const result = settleStep(
      count,
      left.map(([path]) => ({ path, reason: isTaken(path) ? 'taken' : 'changed', isNameTaken: false })),
      false,
    );
    if (count > 0) {
      moves = outcome.moved;
      notes = outcome.merged ?? {};
      created = preview.foldersToCreate;
      stamps = photoStamps(Object.values(moves));
    }
    await refreshFolders();
    return result;
  };

  const change: LibraryChange = {
    get label() {
      return i18n.t('library.renameSteps.moveByDate', { count: Object.keys(moves).length });
    },
    movesFiles: true,
    leavesNamesFree: () => areNamesFree,
    // From the press on, and not only once the files move.
    undo: () => holdRatings(undo(), coversPhotos(Object.values(moves))),
    redo: () => holdRatings(redo(), coversPhotos(Object.keys(moves))),
  };
  recordLibraryChange(change, at);
};
