import i18n from 'i18next';
import { useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { useVideoExportStore } from '../../store/videoExport';
import { Status } from '../../types/export';
import { askBeforeClose } from './closeQuestion';

interface Work {
  hasFailed(): boolean;
  isRunning(): boolean;
  question(): string;
  store: { subscribe(listener: () => void): () => void };
}

const denoising = () => useUIStore.getState().denoiseModalState;
const exportQuestion = () => i18n.t('modals.unfinishedClose.exporting');

/** Work that writes its files by itself and does not go on at the next start. */
const WORK: Array<Work> = [
  {
    hasFailed: () => useProcessStore.getState().exportState.status === Status.Error,
    isRunning: () => useProcessStore.getState().exportState.status === Status.Exporting,
    question: exportQuestion,
    store: useProcessStore,
  },
  {
    hasFailed: () => useVideoExportStore.getState().errors.length > 0,
    isRunning: () => useVideoExportStore.getState().status === 'exporting',
    question: exportQuestion,
    store: useVideoExportStore,
  },
  {
    hasFailed: () => denoising().error !== null,
    // A single photo ends in a preview that is saved by hand, so closing when it is done would lose it.
    isRunning: () => denoising().isProcessing && denoising().targetPaths.length > 1,
    question: () => i18n.t('modals.unfinishedClose.denoising'),
    store: useUIStore,
  },
];

const succeeds = ({ hasFailed, isRunning, store }: Work) =>
  new Promise<boolean>((resolve) => {
    const unsubscribe = store.subscribe(() => {
      if (isRunning()) return;
      unsubscribe();
      resolve(!hasFailed());
    });
  });

export const unfinishedFilesCloseGuard = async () => {
  const running = WORK.filter((work) => work.isRunning());
  if (running.length === 0) return true;
  return askBeforeClose(running[0].question(), {
    title: i18n.t('modals.unfinishedClose.title'),
    okLabel: i18n.t('modals.unfinishedClose.closeAnyway'),
    cancelLabel: i18n.t('modals.confirm.cancel'),
    // After a failure the window stays, with the message about it.
    settled: Promise.all(running.map(succeeds)).then((results) => results.every(Boolean)),
  });
};
