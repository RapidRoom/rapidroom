import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
import type { Snapshot } from '../types/editor';
import type { Adjustments } from '../utils/adjustments';
import { debouncedSave } from '../utils/editorAutosave';
import { photosLeft } from '../utils/filterExitUndo';
import { forgetLibraryChange, NOTHING_STEPPED, recordLibraryChange, type LibraryChange } from '../utils/libraryUndo';
import { followPhoto, isHeldBack, queuePhotosWrite, type FollowedPhoto } from '../utils/photoWriteQueue';
import { askedAt, inValueOrder } from '../utils/rapidroom/pendingValues';
import { debouncedSetHistory, useEditorStore } from './useEditorStore';
import { createVirtualCopy } from './useNavigatorStore';
import { useUIStore } from './useUIStore';

interface SnapshotState {
  path: string | null;
  snapshots: Snapshot[];
  renamingId: string | null;
}

export const useSnapshotStore = create<SnapshotState>(() => ({ path: null, snapshots: [], renamingId: null }));

const isOpenPath = (path: string) => useEditorStore.getState().selectedImage?.path === path;

const snapshotStates = new Map<string, Promise<unknown>>();

export const loadSnapshots = (path: string) => {
  if (useSnapshotStore.getState().path !== path) snapshotStates.clear();
  return invoke<Snapshot[]>(Invokes.SnapshotList, { path })
    .then((snapshots) => {
      if (isOpenPath(path)) {
        useSnapshotStore.setState((state) => ({
          path,
          snapshots,
          renamingId: state.path === path ? state.renamingId : null,
        }));
      }
    })
    .catch((err) => console.error('Failed to load snapshots:', err));
};

/** In the photo's turn: after its own saves, and under its new name after a rename. Whether it worked. */
const run = async (path: string, action: (now: string) => Promise<unknown>) => {
  const photo: FollowedPhoto = { path };
  const unfollow = followPhoto(photo);
  let isDone = false;
  try {
    await queuePhotosWrite([path], ([now]) => action(now));
    isDone = true;
  } catch (err) {
    toast.error(i18n.t('editor.snapshots.failed', { err: String(err) }));
  }
  unfollow();
  if (photo.path) await loadSnapshots(photo.path);
  return isDone;
};

export const setRenamingSnapshot = (renamingId: string | null) => useSnapshotStore.setState({ renamingId });

export const createSnapshot = (path: string, from: { stepId?: string; adjustments?: Adjustments } = {}) => {
  debouncedSave.flush();
  return run(path, async (now) => {
    const existing = await invoke<Snapshot[]>(Invokes.SnapshotList, { path: now });
    const names = new Set(existing.map((snapshot) => snapshot.name));
    let number = existing.length + 1;
    while (names.has(i18n.t('editor.snapshots.defaultName', { number }))) number += 1;
    const name = i18n.t('editor.snapshots.defaultName', { number });
    const created = await (from.stepId
      ? invoke<Pick<Snapshot, 'id'>>(Invokes.SnapshotFromStep, { path: now, stepId: from.stepId, name })
      : invoke<Pick<Snapshot, 'id'>>(Invokes.SnapshotCreate, { path: now, name, adjustments: from.adjustments }));
    if (isOpenPath(now)) setRenamingSnapshot(created.id);
  });
};

export const prefetchSnapshot = (path: string, { id, at }: Snapshot) => {
  const key = `${path}\n${id}\n${at}`;
  let state = snapshotStates.get(key);
  if (!state) {
    state = invoke<unknown>(Invokes.SnapshotState, { path, id });
    state.catch(() => snapshotStates.delete(key));
    snapshotStates.set(key, state);
  }
  return state;
};

export const applySnapshot = (path: string, snapshot: Snapshot, onApplied: (adjustments: unknown) => void) => {
  debouncedSave.flush();
  return prefetchSnapshot(path, snapshot)
    .then((state) => {
      if (isOpenPath(path)) onApplied(state);
    })
    .catch((err) => toast.error(i18n.t('editor.snapshots.failed', { err: String(err) })));
};

interface SnapshotContent {
  version: number;
  at: number;
  adjustments: unknown;
}

/**
 * The steps of updates, for a snapshot that is deleted: it is gone for good. With their photo, because a virtual copy
 * has the snapshots of its photo with the same ids.
 */
const updates = new Map<string, Array<{ change: LibraryChange; photo: FollowedPhoto }>>();

/** What the snapshot had stays here, with its masks: the photo's file no longer has it. */
const recordUpdate = (path: string, id: string, name: string, now: number, before: SnapshotContent, place: number) => {
  let other = before;
  let shownAt = now;
  const swap = async () => {
    if ((await photosLeft([path])).length === 0) return NOTHING_STEPPED;
    let outcome: unknown = false;
    await run(path, async () => {
      const args = { path, id, expectedAt: shownAt, content: other };
      const replaced = await invoke<SnapshotContent | null>(Invokes.SnapshotPutBack, args);
      if (!replaced) {
        toast.info(i18n.t('library.navigator.undo.newerStays', { names: name }));
        outcome = NOTHING_STEPPED;
        return;
      }
      shownAt = other.at;
      other = replaced;
      outcome = true;
    });
    return outcome;
  };
  const change: LibraryChange = {
    label: i18n.t('editor.snapshots.undoUpdate', { name }),
    undo: swap,
    redo: swap,
  };
  const photo: FollowedPhoto = { path };
  followPhoto(photo);
  updates.set(id, [...(updates.get(id) ?? []), { change, photo }]);
  recordLibraryChange(change, place);
};

export const updateSnapshot = (path: string, id: string) => {
  debouncedSave.flush();
  // An edit made just before it comes before it in the undo order too.
  debouncedSetHistory.flush();
  const name = useSnapshotStore.getState().snapshots.find((snapshot) => snapshot.id === id)?.name ?? '';
  return inValueOrder(askedAt(), (edit) => {
    // Its place is in the line of the photo's own writes.
    edit.earlier = null;
    // A rename that begins from here on waits for it. One that runs already comes before it.
    if (!isHeldBack(path)) edit.names = [path];
    return run(path, async (now) => {
      edit.names = [now];
      const updated = await invoke<{ at: number; before: SnapshotContent | null }>(Invokes.SnapshotUpdate, {
        path: now,
        id,
      });
      if (updated.before) recordUpdate(now, id, name, updated.at, updated.before, edit.at);
    });
  });
};

export const renameSnapshot = (path: string, id: string, name: string) =>
  run(path, (now) => invoke(Invokes.SnapshotRename, { path: now, id, name }));

export const deleteSnapshot = (path: string, id: string) =>
  run(path, async (now) => {
    await invoke(Invokes.SnapshotDelete, { path: now, id });
    const steps = updates.get(id) ?? [];
    steps.filter(({ photo }) => photo.path === now).forEach(({ change }) => forgetLibraryChange(change));
    updates.set(
      id,
      steps.filter(({ photo }) => photo.path !== now),
    );
  });

export const snapshotToVirtualCopy = (path: string, id: string) =>
  run(path, (now) => createVirtualCopy(now, id)).then((isDone) =>
    isDone ? useUIStore.getState().libraryRefreshHandler?.() : undefined,
  );
