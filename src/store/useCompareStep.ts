import { useShallow } from 'zustand/react/shallow';
import type { Snapshot } from '../types/editor';
import { adjustmentsFromMetadata } from '../utils/developDefaults';
import { normalizeLoadedAdjustments } from '../utils/adjustments';
import {
  isStepCompareOpen,
  makeCompareStep,
  withoutCompareStep,
  type CompareStep,
} from '../utils/rapidroom/compareStep';
import { reduceReferenceView } from '../utils/referenceView';
import { useSavedHistoryStore } from '../utils/savedHistory';
import { prefetchHistoryEntry, useEditorStore } from './useEditorStore';
import { useSettingsStore } from './useSettingsStore';
import { prefetchSnapshot, useSnapshotStore } from './useSnapshotStore';

// "Compare with this step": before/after renders the chosen step where it renders the original otherwise.

/** Only the newest request opens when its recipe had to be read first. */
let request = 0;

const open = (step: Omit<CompareStep, 'id'>) => {
  const saved = useSettingsStore.getState().appSettings?.compareMode ?? 'toggle';
  useEditorStore.getState().setEditor((state) =>
    state.selectedImage?.path === step.path && state.selectedImage.isReady
      ? {
          compareStep: makeCompareStep(step),
          // The saved mode "toggle" shows one picture at a time; a comparison starts with both.
          compareView: state.compareView !== 'off' ? state.compareView : saved === 'toggle' ? 'sideBySide' : saved,
          referenceView: reduceReferenceView(state.referenceView, { type: 'exit' }),
          showOriginal: false,
          previewOverride: null,
        }
      : state,
  );
};

export const stopStepCompare = () => {
  request += 1;
  useEditorStore.getState().setEditor((state) => (state.compareStep ? withoutCompareStep(state) : state));
};

export const compareWithHistoryStep = (index: number) => {
  const mine = ++request;
  const { history, historyLabels, historySteps, selectedImage } = useEditorStore.getState();
  const path = selectedImage?.path;
  if (!path) return;
  const label = historyLabels[index] ?? '';
  const adjustments = history[index];
  if (adjustments) {
    open({ path, kind: 'history', label, adjustments });
    return;
  }
  const id = historySteps[index]?.id;
  if (!id) return;
  // A step saved in an earlier session: its recipe is read first.
  const stop = useEditorStore.subscribe((state) => {
    const at = state.historySteps.findIndex((step) => step.id === id);
    const loaded = state.history[at];
    if (mine === request && at >= 0 && !loaded && state.selectedImage?.path === path) return;
    stop();
    if (mine === request && loaded) open({ path, kind: 'history', label, adjustments: loaded });
  });
  prefetchHistoryEntry(index);
};

export const compareWithSnapshot = (path: string, snapshot: Snapshot) => {
  const mine = ++request;
  return prefetchSnapshot(path, snapshot).then(
    (state) => {
      if (mine !== request) return;
      const { id, at, name } = snapshot;
      open({ path, kind: 'snapshot', source: { id, at }, label: name, adjustments: adjustmentsFromMetadata(state) });
    },
    () => {},
  );
};

export const compareWithSavedSnapshot = (path: string, id: string) => {
  request += 1;
  const snapshot = useSavedHistoryStore.getState().snapshots.find((item) => item.id === id);
  if (!snapshot) return;
  const adjustments = normalizeLoadedAdjustments(structuredClone(snapshot.adjustments));
  open({ path, kind: 'saved', source: { id }, label: snapshot.name, adjustments });
};

useEditorStore.subscribe((state, previous) => {
  const step = state.compareStep;
  if (!step) return;
  if (state.selectedImage?.path !== step.path) {
    stopStepCompare();
    return;
  }
  // The step alone fills the canvas: an edit, also an Undo, shows the photo again. A finished denoise is no edit.
  if (
    state.showOriginal &&
    previous.showOriginal &&
    state.adjustments !== previous.adjustments &&
    state.aiBaseRevision === previous.aiBaseRevision
  ) {
    state.setEditor({ showOriginal: false, previewOverride: null });
    return;
  }
  if (step.kind !== 'history' || state.history === previous.history) return;
  const at = previous.history.indexOf(step.adjustments);
  const next = state.history[at];
  if (!next || next === step.adjustments || state.history.includes(step.adjustments)) return;
  // An AI result went into this very step: show the step with it.
  const details = state.historyDetails[at];
  const isSameStep = details
    ? details === previous.historyDetails[at]
    : !!state.historySteps[at]?.id && state.historySteps[at].id === previous.historySteps[at]?.id;
  if (isSameStep) state.setEditor({ compareStep: makeCompareStep({ ...step, adjustments: next }) });
});

// A Snapshot that was deleted, or updated to other settings, is not what the picture shows any more.
useSnapshotStore.subscribe(({ path, snapshots }) => {
  const { compareStep: step } = useEditorStore.getState();
  if (step?.kind !== 'snapshot' || step.path !== path) return;
  if (!snapshots.some(({ id, at }) => id === step.source?.id && at === step.source.at)) stopStepCompare();
});
useSavedHistoryStore.subscribe(({ snapshots }) => {
  const { compareStep: step } = useEditorStore.getState();
  if (step?.kind === 'saved' && !snapshots.some(({ id }) => id === step.source?.id)) stopStepCompare();
});

/** Which row is the chosen one, and whether its comparison is on the screen. */
export const useChosenStep = () =>
  useEditorStore(
    useShallow((state) => ({
      kind: state.compareStep?.kind ?? null,
      sourceId: state.compareStep?.source?.id ?? null,
      historyIndex: state.compareStep?.kind === 'history' ? state.history.indexOf(state.compareStep.adjustments) : -1,
      isOpen: isStepCompareOpen(state),
    })),
  );

/** The name now: a Snapshot can be renamed while it is compared. */
export const useCompareStepName = (step: CompareStep | null) => {
  const snapshot = useSnapshotStore((state) =>
    step?.kind === 'snapshot' ? state.snapshots.find(({ id }) => id === step.source?.id)?.name : undefined,
  );
  const saved = useSavedHistoryStore((state) =>
    step?.kind === 'saved' ? state.snapshots.find(({ id }) => id === step.source?.id)?.name : undefined,
  );
  return snapshot ?? saved ?? step?.label ?? '';
};
