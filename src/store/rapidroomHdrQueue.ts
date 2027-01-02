import { invoke } from '@tauri-apps/api/core';
import { dirname } from '@tauri-apps/api/path';
import { open } from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import { Invokes } from '../types/invokes';
import type { HdrSettings } from '../types/library';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { stackMergedResult } from '../utils/photoStacks';
import { followPhotos } from '../utils/photoWriteQueue';
import { lastHdrSettings, rememberHdrSettings } from '../utils/rapidroom/hdrSettings';
import { JobKind, JobStatus, useProcessStore } from './useProcessStore';
import { useUIStore } from './useUIStore';
import { isProjectPath, isVideoPath } from './useVideoStore';

/** The engine takes no more than this, as in the merge window. */
export const MAX_HDR_PHOTOS = 9;

export interface BracketFacts {
  /** The name of a merged photo that lies beside these photos already. */
  merged: string | null;
  isWritable: boolean;
}

interface Merge {
  key: number;
  sources: ReturnType<typeof followPhotos>;
  count: number;
  settings: HdrSettings;
  destinationDir: string | null;
  isStopped: boolean;
}

interface HdrQueueState {
  /** The running merge comes first. */
  merges: Merge[];
}

/** HDR merges that run one after the other, since each needs about 3 GB (#1228). */
export const useHdrQueue = create<HdrQueueState>(() => ({ merges: [] }));

const DISK_FULL = /os error (?:28|112|122)\b/;
/** When the drive is gone, all of them fail. */
const MAX_LISTED = 8;
const PREFIX = /^MERGE_\w+:\s*/;

let counter = 0;
let lastId = 0;
/** The number of the merge that the backend works on. Each new one is higher: stopping one stops all before it. */
let runningId: number | null = null;

const nameOf = (path: string) => path.split(/[\\/]/).at(-1)!;
export const mergeName = ({ sources }: Merge) => nameOf(sources.photos[0].path ?? sources.names()[0] ?? '');

const stopRunning = () => {
  if (runningId === null) return;
  invoke(Invokes.StopBackgroundMerge, { id: runningId }).catch((err) => console.error('Failed to stop a merge:', err));
};

const waitForMergeWindow = () =>
  new Promise<void>((resolve) => {
    if (!useUIStore.getState().mergeModalState.isOpen) return resolve();
    const unsubscribe = useUIStore.subscribe(({ mergeModalState }) => {
      if (mergeModalState.isOpen) return;
      unsubscribe();
      resolve();
    });
  });

interface MergedFile {
  path: string;
  unalignedCount: number;
}

const mergeOne = async (merge: Merge): Promise<MergedFile> => {
  const { count, destinationDir, settings, sources } = merge;
  for (;;) {
    let isInterrupted = false;
    try {
      return await sources.withNames(
        (paths) => {
          if (merge.isStopped) throw new Error('Stopped');
          if (paths.length < count) throw new Error(i18n.t('modals.hdrBrackets.photoGone'));
          const id = (runningId = lastId = Math.max(lastId + 1, Date.now()));
          return invoke<MergedFile>(Invokes.MergeHdrInBackground, { id, paths, settings, destinationDir });
        },
        // A rename or delete of these photos does not wait for the merge: that starts again under the new names.
        () => {
          isInterrupted = true;
          stopRunning();
        },
      );
    } catch (error) {
      if (!isInterrupted || merge.isStopped) throw error;
    } finally {
      runningId = null;
    }
  }
};

let isRunning = false;

const runQueue = async () => {
  if (isRunning) return;
  isRunning = true;
  const { startJob, updateJob } = useProcessStore.getState();
  const jobId = startJob(JobKind.HdrMerge, { progress: { current: 0, total: 0 } });
  const failures: string[] = [];
  let merged = 0;
  let skipped = 0;
  let unaligned = 0;
  let done = 0;
  const waiting = () => useHdrQueue.getState().merges;
  const showProgress = () => {
    const [merge] = waiting();
    updateJob(jobId, {
      detail: merge ? mergeName(merge) : null,
      // Another one came after "stop all".
      ...(waiting().some(({ isStopped }) => !isStopped) && { status: JobStatus.Running }),
      progress: { current: done, total: done + waiting().length },
    });
  };
  const unsubscribe = useHdrQueue.subscribe(showProgress);
  showProgress();
  while (waiting().length > 0) {
    await waitForMergeWindow();
    const [merge] = waiting();
    // Skipped while the window was open.
    if (!merge) {
      skipped += 1;
      break;
    }
    const name = mergeName(merge);
    let isFull = false;
    try {
      const { path, unalignedCount } = await mergeOne(merge);
      merged += 1;
      unaligned += unalignedCount;
      await merge.sources.withNames((names) => stackMergedResult(path, names));
      const refresh = useUIStore.getState().libraryRefreshHandler;
      await Promise.resolve(refresh?.()).catch((err) => console.error('Failed to refresh after a merge:', err));
    } catch (error) {
      if (merge.isStopped) skipped += 1;
      else {
        const reason = String(error instanceof Error ? error.message : error).replace(PREFIX, '');
        isFull = DISK_FULL.test(reason);
        failures.push(`${name}: ${reason}`);
      }
    }
    merge.sources.stop();
    done += 1;
    const rest = waiting().filter((other) => other !== merge);
    if (isFull && rest.length > 0) {
      failures.push(i18n.t('modals.hdrBrackets.diskFull', { number: rest.length }));
      rest.forEach(({ sources }) => sources.stop());
      done += rest.length;
      useHdrQueue.setState({ merges: [] });
    } else useHdrQueue.setState({ merges: rest });
  }
  unsubscribe();
  isRunning = false;

  const lines = [
    merged > 0 && i18n.t('modals.hdrBrackets.merged', { number: merged }),
    unaligned > 0 && i18n.t('modals.merge.unalignedImages', { count: unaligned }),
    failures.length > 0 && i18n.t('modals.hdrBrackets.failed'),
    ...failures.slice(0, MAX_LISTED),
    failures.length > MAX_LISTED && i18n.t('history.labels.more', { number: failures.length - MAX_LISTED }),
  ].filter((line) => line !== false);
  if (failures.length > 0) {
    const error = lines.join('\n');
    updateJob(jobId, { detail: null, error, status: JobStatus.Error });
    toast.error(error, { autoClose: false, className: 'whitespace-pre-line' });
    return;
  }
  updateJob(jobId, { detail: null, status: merged === 0 && skipped > 0 ? JobStatus.Cancelled : JobStatus.Success });
  if (unaligned > 0) toast.warning(lines.join('\n'), { autoClose: false, className: 'whitespace-pre-line' });
  else if (merged > 0) toast.success(lines[0]);
};

/** Skips the one with this key, or stops all. */
export const stopHdrMerges = (key?: number) => {
  const { merges } = useHdrQueue.getState();
  const [first] = merges;
  const isChosen = (merge: Merge) => key === undefined || merge.key === key;
  const stays = (merge: Merge) => !isChosen(merge) || (merge === first && runningId !== null);
  merges.filter(isChosen).forEach((merge) => (merge.isStopped = true));
  merges.filter((merge) => !stays(merge)).forEach(({ sources }) => sources.stop());
  // The running one leaves the list once the backend has stopped.
  useHdrQueue.setState({ merges: merges.filter(stays) });
  if (first && isChosen(first)) stopRunning();
};

const CLOSE_WAIT_MS = 5000;

/** Before the app closes: a merge that is being saved removes its unfinished file. */
export const dropHdrMerges = () =>
  new Promise<void>((resolve) => {
    stopHdrMerges();
    if (useHdrQueue.getState().merges.length === 0) return resolve();
    const unsubscribe = useHdrQueue.subscribe(({ merges }) => merges.length === 0 && end());
    const timer = setTimeout(() => end(), CLOSE_WAIT_MS);
    const end = () => {
      clearTimeout(timer);
      unsubscribe();
      resolve();
    };
  });

/** The last one: after a question that keeps the window open, the merges go on. */
export const hdrMergesCloseGuard = async () => {
  await dropHdrMerges();
  return true;
};

/** Asks once for a folder when some of the photos lie where nothing can be saved. False when that is refused. */
export const queueHdrMerges = async (
  brackets: Array<{ paths: string[]; isWritable: boolean }>,
  settings: HdrSettings,
): Promise<boolean> => {
  if (brackets.length === 0 || !guardOfflineCommand(Invokes.MergeHdrInBackground)) return false;
  const readOnly = brackets.find(({ isWritable }) => !isWritable);
  const folder = readOnly
    ? await open({
        directory: true,
        defaultPath: await dirname(readOnly.paths[0]),
        title: i18n.t('modals.hdrBrackets.chooseFolder'),
      })
    : null;
  if (readOnly && !folder) return false;
  rememberHdrSettings(settings);
  const added = brackets.map(({ isWritable, paths }): Merge => ({
    key: ++counter,
    sources: followPhotos(paths),
    count: paths.length,
    settings,
    destinationDir: isWritable ? null : folder,
    isStopped: false,
  }));
  useHdrQueue.setState(({ merges }) => ({ merges: [...merges, ...added] }));
  void runQueue();
  return true;
};

export const readBracketFacts = (brackets: string[][]) =>
  invoke<BracketFacts[]>(Invokes.ReadBracketFacts, { brackets });

export const canMergeHdr = (paths: string[]) =>
  paths.length >= 2 &&
  paths.length <= MAX_HDR_PHOTOS &&
  !paths.some((path) => isVideoPath(path) || isProjectPath(path));

/** Lightroom's Ctrl+Shift+H: no window. */
export const mergeHdrWithLastSettings = async (paths: string[]) => {
  if (!canMergeHdr(paths) || !guardOfflineCommand(Invokes.MergeHdrInBackground)) return;
  try {
    const [{ isWritable }] = await readBracketFacts([paths]);
    await queueHdrMerges([{ paths, isWritable }], lastHdrSettings());
  } catch (error) {
    toast.error(String(error));
  }
};
