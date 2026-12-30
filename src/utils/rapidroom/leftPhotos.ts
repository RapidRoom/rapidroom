import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../../types/invokes';
import { nameList } from '../libraryOps';
import { forgetLibraryChanges, forgetUndoneChanges, NOTHING_STEPPED } from '../libraryUndo';

// #938: photos that the undo or redo of a rename or a date-folder move has to leave where they are.

const REASONS = ['taken', 'changed', 'gone'] as const;

export interface LeftPhoto {
  path: string;
  /** `taken`: another file has the name. `changed`: the photo's file is not the one from before. */
  reason: (typeof REASONS)[number];
  isNameTaken: boolean;
}

/** Size and time of each photo that is still there, as the backend gave them. */
export type PhotoStamps = Record<string, unknown>;

/** A photo's path without its extension: a RAW+JPEG pair stays together. */
export const photoKey = (path: string) => path.replace(/\.[^./\\]*$/, '').toLowerCase();

/** For later: if this fails, only the check for changed files is left out. */
export const photoStamps = (paths: string[]): Promise<PhotoStamps> =>
  invoke<PhotoStamps>(Invokes.PhotoStamps, { paths }).catch((err) => {
    console.error('Failed to note the files of an undo step:', err);
    return {};
  });

const report = (left: LeftPhoto[]) => {
  for (const reason of REASONS) {
    const names = left.filter((photo) => photo.reason === reason).map(({ path }) => path.split(/[\\/]/).at(-1)!);
    if (names.length > 0) toast.warning(i18n.t(`library.renameSteps.${reason}`, { names: nameList(names) }));
  }
};

/** Names the photos that stayed, and gives the outcome of a step that moved `count` photos. */
export const settleStep = (count: number, left: LeftPhoto[], isUndo: boolean) => {
  report(left);
  const isBlocked = left.some(({ reason }) => reason === 'taken');
  const isGivenUp = left.some(({ reason }) => reason !== 'taken');
  if (left.length > 0 && count > 0) forgetUndoneChanges();
  if (isUndo && isGivenUp && left.some(({ isNameTaken }) => isNameTaken)) {
    // Older steps would reach the photos that have these names now.
    forgetLibraryChanges();
  } else if (isBlocked && (isUndo || count === 0)) {
    // It works once the name is free. Until then no older step may run, for the same reason.
    return false;
  }
  return count > 0 ? true : NOTHING_STEPPED;
};
