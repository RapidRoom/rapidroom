import i18n from 'i18next';
import { JobKind, JobStatus, useProcessStore } from '../../store/useProcessStore';
import { dropHdrMerges, useHdrQueue } from '../../store/rapidroomHdrQueue';
import { useUIStore } from '../../store/useUIStore';
import { useVideoExportStore } from '../../store/videoExport';
import { Status } from '../../types/export';
import { askBeforeClose } from './closeQuestion';

interface Work {
  isRunning(): boolean;
  /** Whether the question asked about it still holds. Unless given, as long as it runs. */
  goesOn?(): boolean;
  /** Called when the question is asked. The answer is read once the work is over: nothing is lost by closing then. */
  watch(): () => boolean;
  question(): string;
  store: { subscribe(listener: () => void): () => void };
}

type Stage = 'computing' | 'saving' | 'unsaved';

/** A result that is shown in its dialog and saved by hand. */
interface Result {
  isOpen: boolean;
  isProcessing: boolean;
  isSaving?: boolean;
  isSaved?: boolean;
}

const stageOf = (result: Result, hasPreview: boolean): Stage | null => {
  if (!result.isOpen || result.isSaved) return null;
  if (result.isSaving) return 'saving';
  if (result.isProcessing) return 'computing';
  return hasPreview ? 'unsaved' : null;
};

const merge = () => useUIStore.getState().mergeModalState;
const denoising = () => useUIStore.getState().denoiseModalState;
const mergeStage = () => stageOf(merge(), merge().preview !== null);
/** Several photos are written by themselves, one is a result like a merge. */
const denoiseStage = () =>
  denoising().targetPaths.length > 1 ? null : stageOf(denoising(), denoising().previewBase64 !== null);

/** Saving can start right after the question about an unsaved result was asked: that does not answer it. */
const stillAt = (asked: Stage, now: Stage | null) => now === asked || (asked === 'unsaved' && now === 'saving');

// A calculation that ends leaves a result to save, or an error to read: the window stays then.
const mergeWork = (stage: Stage, question: () => string): Work => ({
  isRunning: () => mergeStage() === stage,
  goesOn: () => stillAt(stage, mergeStage()),
  watch: () => () => !merge().isOpen || !!merge().isSaved,
  question,
  store: useUIStore,
});
const denoiseWork = (stage: Stage, question: () => string): Work => ({
  isRunning: () => denoiseStage() === stage,
  goesOn: () => stillAt(stage, denoiseStage()),
  watch: () => () => !denoising().isOpen || !!denoising().isSaved,
  question,
  store: useUIStore,
});

const mergeUnsaved = () => i18n.t('modals.unfinishedClose.mergeUnsaved');
const denoiseUnsaved = () => i18n.t('modals.unfinishedClose.denoiseUnsaved');
const exportQuestion = () => i18n.t('modals.unfinishedClose.exporting');

const transfers = () =>
  Object.values(useProcessStore.getState().jobs).filter(
    (job) => job.kind === JobKind.Copy || job.kind === JobKind.Move,
  );
const failedJobs = (kind: JobKind) =>
  Object.values(useProcessStore.getState().jobs).filter((job) => job.kind === kind && job.status === JobStatus.Error);
const failedTransfers = () => transfers().filter((job) => job.status === JobStatus.Error);

let failedQuietly = 0;
/** For a copy or move that left photos out but ends its job as a success: closing would take the message away. */
export const noteFailedTransfer = () => {
  failedQuietly += 1;
};

/**
 * Work that would be lost, or left half done, by closing: none of it goes on at the next start. The
 * first one that is running words the question, so what lasts longest comes first.
 */
const WORK: Array<Work> = [
  mergeWork('unsaved', mergeUnsaved),
  denoiseWork('unsaved', denoiseUnsaved),
  {
    isRunning: () => useProcessStore.getState().exportState.status === Status.Exporting,
    watch: () => () => useProcessStore.getState().exportState.status !== Status.Error,
    question: exportQuestion,
    store: useProcessStore,
  },
  {
    isRunning: () => useVideoExportStore.getState().status === 'exporting',
    watch: () => () => useVideoExportStore.getState().errors.length === 0,
    question: exportQuestion,
    store: useVideoExportStore,
  },
  {
    isRunning: () => useHdrQueue.getState().merges.length > 0,
    watch: () => {
      const earlier = new Set(failedJobs(JobKind.HdrMerge).map((job) => job.id));
      return () => failedJobs(JobKind.HdrMerge).every((job) => earlier.has(job.id));
    },
    question: () => i18n.t('modals.unfinishedClose.mergingBrackets'),
    store: useHdrQueue,
  },
  {
    isRunning: () => denoising().isProcessing && denoising().targetPaths.length > 1,
    watch: () => () => denoising().error === null,
    question: () => i18n.t('modals.unfinishedClose.denoising'),
    store: useUIStore,
  },
  {
    isRunning: () => {
      const { running, status } = useProcessStore.getState().importState;
      return !!running || status === Status.Importing;
    },
    watch: () => {
      const failures = useProcessStore.getState().importState.failedRuns;
      return () => {
        const { failedRuns, status } = useProcessStore.getState().importState;
        return failedRuns === failures && status !== Status.Error;
      };
    },
    question: () => i18n.t('modals.unfinishedClose.importing'),
    store: useProcessStore,
  },
  {
    isRunning: () => transfers().some((job) => job.status === JobStatus.Running),
    watch: () => {
      const earlier = new Set(failedTransfers().map((job) => job.id));
      const quiet = failedQuietly;
      return () => failedQuietly === quiet && failedTransfers().every((job) => earlier.has(job.id));
    },
    question: () => i18n.t('modals.unfinishedClose.transferring'),
    store: useProcessStore,
  },
  mergeWork('computing', () => i18n.t('modals.unfinishedClose.merging')),
  denoiseWork('computing', () => i18n.t('modals.unfinishedClose.denoisingOne')),
  mergeWork('saving', mergeUnsaved),
  denoiseWork('saving', denoiseUnsaved),
];

/** Resolves when the work is over, with whether the window may close then. */
const ends = ({ goesOn, isRunning, store, watch }: Work) => {
  const stillRunning = goesOn ?? isRunning;
  const endedWell = watch();
  return new Promise<boolean>((resolve) => {
    const unsubscribe = store.subscribe(() => {
      if (stillRunning()) return;
      // Moves back to several folders follow each other: the next one has not started yet.
      setTimeout(() => {
        if (stillRunning()) return;
        unsubscribe();
        resolve(endedWell());
      });
    });
  });
};

/** No as soon as one of them ends badly, without waiting for the others. */
const allEndWell = (running: Array<Work>) =>
  new Promise<boolean>((resolve) => {
    const results = running.map(ends);
    results.forEach((result) => void result.then((well) => well || resolve(false)));
    void Promise.all(results).then(() => resolve(true));
  });

export const unfinishedFilesCloseGuard = async () => {
  const running = WORK.filter((work) => work.isRunning());
  if (running.length === 0) return true;
  const isClosing = await askBeforeClose(running[0].question(), {
    title: i18n.t('modals.unfinishedClose.title'),
    okLabel: i18n.t('modals.unfinishedClose.closeAnyway'),
    cancelLabel: i18n.t('modals.confirm.cancel'),
    // After a failure the window stays, with the message about it.
    settled: allEndWell(running),
  });
  if (isClosing) await dropHdrMerges();
  return isClosing;
};
