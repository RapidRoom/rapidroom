import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';
import type { StackMember } from '../../types/library';
import { useLibraryStore } from '../../store/useLibraryStore';
import { photosLeft } from '../filterExitUndo';
import { noteLibraryWriteFailure, trackCommand } from '../libraryMetadataWrites';
import { parentFolder, reportLibraryError } from '../libraryOps';
import { NOTHING_STEPPED, recordLibraryChange, type LibraryChange } from '../libraryUndo';
import { reportNewer } from './newerStays';
import { reportUnsaved, type UnsavedPhoto } from './unsavedPhotos';

// #1329: making, dissolving and reordering stacks as Library undo steps.

export interface StackUpdate {
  path: string;
  stack: StackMember | null;
  /** What it was right before. */
  before?: StackMember | null;
}

interface StacksRestored {
  updates: StackUpdate[];
  changed: string[];
  gone: string[];
  unsaved: UnsavedPhoto[];
}

export function acceptStackUpdates(updates: StackUpdate[]) {
  const byPath = new Map(updates.map((u) => [u.path, u.stack]));
  useLibraryStore.getState().setLibrary((state) => ({
    imageList: state.imageList.map((i) => (byPath.has(i.path) ? { ...i, stack: byPath.get(i.path) } : i)),
  }));
}

/** The step of what the command answered: also the photos that the list does not have, and with their old order. */
export const recordStackStep = (label: (count: number) => string, updates: StackUpdate[], at: number) => {
  if (updates.length === 0) return;
  const paths = updates.map(({ path }) => path);
  let gone = 0;
  const restore = async (isUndo: boolean) => {
    const left = new Set(await photosLeft(paths));
    // One stack each. Copies of a folder have stacks with the same names.
    const groups = new Map<string, Array<{ path: string; from?: StackMember | null; to?: StackMember | null }>>();
    for (const { path, stack, before } of updates) {
      if (!left.has(path)) continue;
      const key = `${parentFolder(path)}\0${(stack ?? before)?.id}`;
      const photo = isUndo ? { path, from: stack, to: before } : { path, from: before, to: stack };
      const group = groups.get(key);
      if (group) group.push(photo);
      else groups.set(key, [photo]);
    }
    const restored = await trackCommand(
      invoke<StacksRestored>(Invokes.RestorePhotoStacks, { groups: [...groups.values()] }),
    );
    acceptStackUpdates(restored.updates);
    gone = paths.length - left.size + restored.gone.length;
    reportNewer(restored.changed);
    if (restored.unsaved.length > 0) noteLibraryWriteFailure();
    reportUnsaved(restored.unsaved, paths);
    if (restored.updates.length > 0) return true;
    return restored.unsaved.length > 0 ? false : NOTHING_STEPPED;
  };
  const step = (isUndo: boolean) => () =>
    restore(isUndo).catch((err) => {
      reportLibraryError(err);
      // It can work later, for example once the drive is back.
      return false;
    });
  const change: LibraryChange = {
    label: label(paths.length),
    get passesOn() {
      return gone === paths.length;
    },
    countGone: async () => gone,
    undo: step(true),
    redo: step(false),
  };
  recordLibraryChange(change, at);
};
