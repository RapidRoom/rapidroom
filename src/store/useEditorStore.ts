import { RefObject } from 'react';
import { describeHistoryChange, initialHistoryDetails, withStepId, type HistoryDetails } from '../utils/editHistory';
import { create } from 'zustand';
import debounce from 'lodash.debounce';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { Adjustments, INITIAL_ADJUSTMENTS, MaskContainer, CropGeometry, pickCropGeometry } from '../utils/adjustments';
import {
  SelectedImage,
  WaveformData,
  BrushSettings,
  HistogramData,
  OverlayMode,
  type HistoryRecord,
  type HistoryStep,
  type PersistedHistoryStep,
  type SpeedEditTarget,
  type ImageDefaults,
} from '../types/editor';
import { CompareView } from '../types/settings';
import { ImageDimensions } from '../hooks/useImageRenderSize';
import { ToolType } from '../types/masks';
import { describeHistoryKeys, sameAdjustmentValue as isSameValue } from '../utils/editHistory';
import { adjustmentsFromMetadata } from '../utils/developDefaults';
import { HslMixerProperty } from '../utils/hslMixer';
import type { InfluenceTarget } from '../utils/rapidroom/influencePreview';
import type { MaskHoverTarget } from '../utils/rapidroom/maskHover';
import type { PrintProfileOptions } from '../utils/rapidroom/printProfile';
import type { ClippingPreviewTarget } from '../utils/rapidroom/clippingPreview';
import { DEFAULT_SPOTS_THRESHOLD } from '../utils/rapidroom/spotsView';
import {
  DEFAULT_REFERENCE_VIEW_STATE,
  ReferenceViewCommand,
  ReferenceViewState,
  reduceReferenceView,
} from '../utils/referenceView';
import { withoutCompareStep, type CompareStep } from '../utils/rapidroom/compareStep';
import { getCroppedDimensions } from '../utils/cropUtils';
import { getDevicePixelRatio } from '../utils/displayScale';
import { trackCommand } from '../utils/libraryMetadataWrites';
import { followPhoto, onPhotosRenamed, queuePhotosWrite, type FollowedPhoto } from '../utils/photoWriteQueue';
import { adoptPendingStrokes, undoPendingStroke } from '../utils/rapidroom/objectStrokes';
import type { SubjectBox } from '../utils/maskUtils';
import type { CopiedSpots } from '../utils/rapidroom/copiedSpots';
import type { StyleStack } from '../utils/styleStack';

export type CenterMarker = 'vignette' | 'centre';

interface InteractivePatch {
  url: string;
  normX: number;
  normY: number;
  normW: number;
  normH: number;
}

interface BaseRenderSize extends ImageDimensions {
  containerHeight: number;
  containerWidth: number;
  offsetX: number;
  offsetY: number;
  // CSS px per image px when fitted (transform scale 1)
  renderScale: number;
}

export type WgpuPhase = 'hidden' | 'arming' | 'live';

interface EditorState {
  // Core Image & Adjustments
  selectedImage: SelectedImage | null;
  adjustments: Adjustments;
  previewOverride: Adjustments | null;

  // History State
  historyDetails: Array<HistoryDetails | null>;
  history: (Adjustments | null)[];
  historyLabels: string[];
  historySteps: HistoryStep[];
  historyIndex: number;

  // Previews & Overlays
  finalPreviewUrl: string | null;
  uncroppedAdjustedPreviewUrl: string | null;
  previewRenderVersion: number;
  previewShowsInfluence: boolean;
  lastRenderedAdjustments: Adjustments | null;
  interactivePatch: InteractivePatch | null;
  showOriginal: boolean;
  referenceView: ReferenceViewState;
  compareView: CompareView;
  splitPosition: number;
  /** What before/after shows instead of the original; see useCompareStep. */
  compareStep: CompareStep | null;
  originalPreview: {
    path: string;
    sourcePath?: string;
    /** The id of the compared step in this picture. */
    step?: number;
    error?: boolean;
    url: string | null;
  } | null;

  // Analytics
  histogram: HistogramData | null;
  waveform: WaveformData | null;
  isWaveformVisible: boolean;
  scopeWhite: number;
  displayRevision: number;
  activeWaveformChannel: string;
  waveformHeight: number;
  /** Session only: weigh the scopes by the selected mask while one is selected. */
  scopesFollowMask: boolean;

  // Interaction State
  isSliderDragging: boolean;
  influence: InfluenceTarget | null;
  /** Print soft proof (view state only; never saved or exported). */
  softProof: PrintProfileOptions | null;
  softProofError: string | null;
  clippingPreview: ClippingPreviewTarget | null;
  /** Photo "Visualize Spots" is on for (view state only; see useSpotsView). */
  spotsViewFor: string | null;
  spotsThreshold: number;
  speedEditTarget: RefObject<SpeedEditTarget | null> | null;
  isSpeedEditActive: boolean;
  zoom: number;
  zoomRequest: { imagePath: string; percent: number | null; resetPosition?: boolean } | null;
  displaySize: ImageDimensions;
  baseRenderSize: BaseRenderSize;
  originalSize: ImageDimensions;

  // Tools State
  isRotationActive: boolean;
  overlayMode: OverlayMode;
  overlayRotation: number;
  isStraightenActive: boolean;
  isAutoStraightening: boolean;
  isWbPickerActive: boolean;
  // The mask whose light the picker sets; null picks the photo's white balance.
  wbPickerMaskId: string | null;
  mixerPickerProperty: HslMixerProperty | null;
  isPointColorPickerActive: boolean;
  pointColorPickerMaskId: string | null;
  isDefringePickerActive: boolean;
  selectedPointColorId: string | null;
  isRelightPickerActive: boolean;
  activeRelightLightId: string | null;
  activeCenterMarker: CenterMarker | null;
  keyPickerMaskId: string | null;
  isGuidedPerspectiveActive: boolean;
  liveRotation: number | null;
  cropSessionSnapshot: { path: string | null; geometry: CropGeometry } | null;
  brushSettings: BrushSettings | null;

  // Masks & AI
  activeMaskContainerId: string | null;
  activeMaskId: string | null;
  activeAiPatchContainerId: string | null;
  activeAiSubMaskId: string | null;
  isMaskControlHovered: boolean;
  maskHover: MaskHoverTarget | null;
  isMaskOverlayHidden: boolean;
  isMaskShapeDragging: boolean;
  isGeneratingAiMask: boolean;
  isGeneratingAi: boolean;
  aiDenoiseProgress: Record<string, number>;
  /** Counts finished denoise, upscale and shake reduction pictures: the same recipe looks different after one. */
  aiBaseRevision: number;
  aiUpscaleProgress: Record<string, number>;
  aiShakeReductionProgress: Record<string, number>;
  isAIConnectorConnected: boolean;
  wgpuPhase: WgpuPhase;
  patchesSentToBackend: Map<string, unknown>;
  shownBoxes: Record<string, { from: string; box: SubjectBox }>;

  // Clipboard
  copiedSectionAdjustments: any | null;
  copiedMask: MaskContainer | null;
  copiedAdjustments: Partial<Adjustments> | null;
  copiedAdjustmentDefaults: {
    adjustments: Partial<Adjustments>;
    defaults: Adjustments;
    styles?: StyleStack | null;
    spots?: CopiedSpots | string | null;
  } | null;
  imageDefaults: ImageDefaults | null;

  // Actions
  setEditor: (updater: Partial<EditorState> | ((state: EditorState) => Partial<EditorState>)) => void;
  pushHistory: (newAdjustments: Adjustments, details?: HistoryDetails | string) => void;
  undo: () => void;
  redo: () => void;
  resetHistory: (initialState: Adjustments, path?: string | null) => void;
  stashHistory: () => void;
  goToHistoryIndex: (index: number) => void;
  dispatchReferenceView: (command: ReferenceViewCommand) => void;
}

export const croppedImageSize = (
  image: { width: number; height: number } | null | undefined,
  orientationSteps: number | undefined,
  crop: Adjustments['crop'],
): ImageDimensions | null =>
  image?.width && image?.height ? getCroppedDimensions(image.width, image.height, orientationSteps || 0, crop) : null;

export const resolvedCopiedDefaults = (
  state: Pick<EditorState, 'copiedAdjustments' | 'copiedAdjustmentDefaults'>,
): Adjustments =>
  state.copiedAdjustments !== null && state.copiedAdjustmentDefaults?.adjustments === state.copiedAdjustments
    ? state.copiedAdjustmentDefaults.defaults
    : INITIAL_ADJUSTMENTS;

export const getZoomContentSize = (
  state: Pick<EditorState, 'originalSize' | 'adjustments'>,
  canvas: ImageDimensions | null = null,
): ImageDimensions =>
  canvas ??
  getCroppedDimensions(
    state.originalSize.width,
    state.originalSize.height,
    state.adjustments.orientationSteps || 0,
    state.adjustments.crop,
  );

export const getZoomPercent = (
  state: Pick<EditorState, 'originalSize' | 'adjustments' | 'displaySize'>,
  canvas: ImageDimensions | null = null,
): number => {
  const contentWidth = getZoomContentSize(state, canvas).width;
  return contentWidth > 0 && state.displaySize.width > 0
    ? (state.displaySize.width * getDevicePixelRatio()) / contentWidth
    : 1.0;
};

/** The photo whose recipe and History the store holds; null between leaving one photo and loading the next. */
export const loadedRecipePath = () => historyPath;
type StoredHistory = Pick<
  EditorState,
  'history' | 'historyDetails' | 'historyLabels' | 'historySteps' | 'historyIndex'
>;

/** True while the open photo's own recipe has not arrived: `adjustments` still holds the previous photo's. */
export const isAwaitingRecipe = (state: Pick<EditorState, 'selectedImage'>) =>
  !!state.selectedImage && !state.selectedImage.isReady && historyPath !== state.selectedImage.path;

/** For a change that the user asks for: true, with a message, while it would be built on the previous photo's values. */
export const refusesChange = () => {
  if (!isAwaitingRecipe(useEditorStore.getState())) return false;
  toast.info(i18n.t('editor.changeSkippedLoading'), { toastId: 'change-skipped-loading' });
  return true;
};
/** The picture itself is not there yet: a mask can be neither placed nor computed. */
export const isPictureOpening = ({ selectedImage }: Pick<EditorState, 'selectedImage'>) =>
  selectedImage?.isReady === false;

/** True, with a message, for a new mask that has to wait for the picture. */
export const refusesNewMask = () => {
  if (!isPictureOpening(useEditorStore.getState())) return false;
  toast.info(i18n.t('editor.changeSkippedLoading'), { toastId: 'change-skipped-loading' });
  return true;
};
const MAX_HISTORY = 50;
const MAX_STORED_HISTORIES = 20;
const ORIGIN_STEP = 'origin';
const storedHistories = new Map<string, StoredHistory>();
onPhotosRenamed((follow) => {
  // All at once: a name can go from one of these photos to another.
  const stored = [...storedHistories];
  storedHistories.clear();
  for (const [from, history] of stored) {
    const to = follow(from);
    if (to !== null && (to !== from || !storedHistories.has(to))) storedHistories.set(to, history);
  }
  // A photo puts its steps away only when the next one opens, also when it was closed in the Library before. The
  // Editor opens a renamed photo under its new name after this, so the steps on screen still have the old one.
  historyPath = historyPath && follow(historyPath);
});
const loadingSteps = new Set<string>();
let historyPath: string | null = null;
let historyGeneration = 0;
let pendingStep: string | null = null;
let resettingHistory = false;
/** True while a loaded recipe replaces the History; that is not an edit. */
export const isResettingHistory = () => resettingHistory;

const freshHistory = (initialState: Adjustments): StoredHistory => ({
  history: [initialState],
  historyLabels: [''],
  historyDetails: [initialHistoryDetails()],
  historySteps: [{}],
  historyIndex: 0,
});

const restoreStoredHistory = (path: string, initialState: Adjustments): StoredHistory | null => {
  const stored = storedHistories.get(path);
  if (!stored || !isSameValue(stored.history[stored.historyIndex], initialState)) return null;
  storedHistories.delete(path);
  const history = [...stored.history];
  history[stored.historyIndex] = initialState;
  return { ...stored, history };
};

const persistedLabel = ({ kind, label, keys }: PersistedHistoryStep) => {
  if (label) {
    if (kind === 'snapshot') return `Snapshot: ${label}`;
    return kind === 'preset' ? `Preset: ${label}` : label;
  }
  switch (kind) {
    case 'paste':
      return 'Paste adjustments';
    case 'reset':
      return 'Reset adjustments';
    case 'import':
      return 'Imported edits';
    default:
      return describeHistoryKeys(keys);
  }
};

const persistedStep = ({ id, at }: PersistedHistoryStep): HistoryStep => ({ id, time: at });

const indexOfStep = (steps: HistoryStep[], id: string | null) => (id ? steps.findIndex((step) => step.id === id) : -1);

const startHistory = () => {
  historyGeneration += 1;
  pendingStep = null;
};

const loadHistoryEntry = (index: number) => {
  const { history, historySteps } = useEditorStore.getState();
  const id = historySteps[index]?.id;
  const path = historyPath;
  if (history[index] || !id || !path) return;
  const key = `${path}\n${id}`;
  if (loadingSteps.has(key)) return;
  loadingSteps.add(key);
  invoke<unknown>(Invokes.HistoryState, { path, id })
    .then((loaded) => {
      if (historyPath !== path) return;
      const adjustments = adjustmentsFromMetadata(loaded);
      useEditorStore.setState((state) => {
        const at = indexOfStep(state.historySteps, id);
        if (at < 0 || state.history[at]) return state;
        const history = [...state.history];
        history[at] = adjustments;
        return { history };
      });
      if (pendingStep === id) {
        pendingStep = null;
        showHistoryEntry(indexOfStep(useEditorStore.getState().historySteps, id));
      }
    })
    .catch(() => {
      if (historyPath !== path) return;
      if (pendingStep === id) pendingStep = null;
      syncPersistedHistory(path, id);
    })
    .finally(() => loadingSteps.delete(key));
};

export const prefetchHistoryEntry = (index: number) => loadHistoryEntry(index);

const syncedHistory = (state: EditorState, steps: PersistedHistoryStep[], failedId: string): StoredHistory => {
  const live = new Set(steps.map((step) => step.id));
  live.delete(failedId);
  const first = indexOfStep(state.historySteps, steps[0]?.id ?? null);
  const originMoved = first < 0 || state.historySteps[first - 1]?.id !== ORIGIN_STEP;
  const synced: StoredHistory = {
    history: [],
    historyDetails: [],
    historyLabels: [],
    historySteps: [],
    historyIndex: 0,
  };
  state.historySteps.forEach((step, i) => {
    if (i === first && originMoved) {
      synced.history.push(null);
      synced.historyLabels.push('');
      synced.historyDetails.push(null);
      synced.historySteps.push({ id: ORIGIN_STEP });
    }
    const isCurrent = i === state.historyIndex;
    const isLive =
      !step.id || live.has(step.id) || (step.id === ORIGIN_STEP && !originMoved && failedId !== ORIGIN_STEP);
    const isCached = !!state.history[i] && !(first >= 0 && i < first);
    if (!isCurrent && !isLive && !isCached) return;
    if (isCurrent) synced.historyIndex = synced.history.length;
    synced.history.push(state.history[i]);
    synced.historyLabels.push(state.historyLabels[i]);
    synced.historyDetails.push(state.historyDetails[i]);
    synced.historySteps.push(step);
  });
  return synced;
};

const syncPersistedHistory = (path: string, failedId: string) =>
  invoke<PersistedHistoryStep[]>(Invokes.HistoryList, { path })
    .catch((): PersistedHistoryStep[] => [])
    .then((steps) => {
      if (historyPath !== path) return;
      useEditorStore.setState((state) => syncedHistory(state, steps, failedId));
      if (indexOfStep(useEditorStore.getState().historySteps, pendingStep) < 0) pendingStep = null;
    });

const showHistoryEntry = (index: number) => {
  if (refusesChange()) return;
  const { history, historySteps, historyIndex } = useEditorStore.getState();
  if (index < 0 || index >= history.length) return;
  const entry = history[index];
  if (!entry) {
    pendingStep = historySteps[index].id ?? null;
    loadHistoryEntry(index);
    return;
  }
  pendingStep = null;
  const undoneAt = Date.now();
  useEditorStore.setState({
    historyIndex: index,
    adjustments: entry,
    historySteps: historySteps.map((step, i) => (i > index && i <= historyIndex ? { ...step, undoneAt } : step)),
  });
  loadHistoryEntry(index - 1);
  loadHistoryEntry(index + 1);
};

const historyTarget = ({ historySteps, historyIndex }: EditorState) => {
  const pending = indexOfStep(historySteps, pendingStep);
  return pending >= 0 ? pending : historyIndex;
};

export const historyTimeline = (state: EditorState) => {
  const { historySteps: steps } = state;
  const target = historyTarget(state);
  return {
    current: target > 0 ? (steps[target].time ?? 0) : null,
    next: target < state.history.length - 1 ? (steps[target + 1].undoneAt ?? 0) : null,
    newest: steps[steps.length - 1]?.time ?? 0,
  };
};

export const seedPersistedHistory = (path: string, base: Adjustments) => {
  const generation = historyGeneration;
  invoke<PersistedHistoryStep[]>(Invokes.HistoryList, { path })
    .then((steps) => {
      if (generation !== historyGeneration || steps.length === 0) return;
      useEditorStore.setState((state) => {
        if (state.history[0] !== base || state.historySteps.some((step) => step.id)) return state;
        const history = [...steps.map(() => null), ...state.history];
        const historyLabels = ['', ...steps.map(persistedLabel), ...state.historyLabels.slice(1)];
        const historySteps = [{ id: ORIGIN_STEP }, ...steps.map(persistedStep), ...state.historySteps.slice(1)];
        const overflow = Math.max(0, history.length - MAX_HISTORY);
        return {
          history: history.slice(overflow),
          historyLabels: historyLabels.slice(overflow),
          historyDetails: [...steps.map(() => null), ...state.historyDetails].slice(overflow),
          historySteps: historySteps.slice(overflow),
          historyIndex: state.historyIndex + steps.length - overflow,
        };
      });
    })
    .catch((err) => console.error('Failed to load edit history:', err));
};

export const debouncedSetHistory = debounce((newAdj: Adjustments, label?: string) => {
  if (label) useEditorStore.getState().pushHistory(newAdj, label);
  else useEditorStore.getState().pushHistory(newAdj);
}, 500);

const historyRecords = new WeakMap<Adjustments, HistoryRecord>();

export const markHistoryRecord = (adjustments: Adjustments, record: HistoryRecord) =>
  historyRecords.set(adjustments, record);

export const takeHistoryRecord = (adjustments: Adjustments) => {
  const record = historyRecords.get(adjustments);
  historyRecords.delete(adjustments);
  return record;
};

const clearHistory = async (path: string) => {
  const photo: FollowedPhoto = { path };
  const unfollow = followPhoto(photo);
  debouncedSetHistory.flush();
  try {
    const { debouncedSave, waitForPendingEditorSaves } = await import('../utils/editorAutosave');
    debouncedSave.flush();
    await waitForPendingEditorSaves();
    const { clearHistoryFile, clearSavedHistory, loadSavedHistory } = await import('../utils/savedHistory');
    if (!photo.path) return;
    const resetIfShown = (now: string) => {
      const state = useEditorStore.getState();
      // Until its own recipe has loaded, `adjustments` holds the previous photo's.
      if (state.selectedImage?.path !== now || isAwaitingRecipe(state)) return false;
      state.resetHistory(state.adjustments, now);
      return true;
    };
    let rest: Promise<unknown> | undefined;
    await queuePhotosWrite([photo.path], async ([now]) => {
      await invoke(Invokes.HistoryClear, { path: now });
      // Comes after the edits that waited: they bring the old History along. Not awaited here, it waits for this.
      rest =
        (resetIfShown(now) && clearSavedHistory(now)) ||
        queuePhotosWrite([now], async ([last]) => {
          storedHistories.delete(last);
          await clearHistoryFile(last);
          if (resetIfShown(last)) await loadSavedHistory(last);
        });
    });
    await rest;
  } finally {
    unfollow();
  }
};

export const clearPersistedHistory = (path: string) =>
  trackCommand(clearHistory(path)).catch(
    (err) => void toast.error(i18n.t('editor.history.clearFailed', { err: String(err) })),
  );

type CanvasToolState = Pick<
  EditorState,
  | 'isWbPickerActive'
  | 'wbPickerMaskId'
  | 'isRelightPickerActive'
  | 'activeCenterMarker'
  | 'mixerPickerProperty'
  | 'isPointColorPickerActive'
  | 'isDefringePickerActive'
  | 'keyPickerMaskId'
>;

export const canvasToolState = (activeTool: Partial<CanvasToolState> = {}): CanvasToolState => ({
  isWbPickerActive: false,
  wbPickerMaskId: null,
  isRelightPickerActive: false,
  activeCenterMarker: null,
  mixerPickerProperty: null,
  isPointColorPickerActive: false,
  isDefringePickerActive: false,
  keyPickerMaskId: null,
  ...activeTool,
});

export const useEditorStore = create<EditorState>((set, get) => ({
  selectedImage: null,
  adjustments: INITIAL_ADJUSTMENTS,
  previewOverride: null,
  ...freshHistory(INITIAL_ADJUSTMENTS),

  finalPreviewUrl: null,
  uncroppedAdjustedPreviewUrl: null,
  previewRenderVersion: 0,
  previewShowsInfluence: false,
  lastRenderedAdjustments: null,
  showOriginal: false,
  referenceView: DEFAULT_REFERENCE_VIEW_STATE,
  compareView: 'off',
  splitPosition: 0.5,
  compareStep: null,
  originalPreview: null,
  histogram: null,
  waveform: null,
  isWaveformVisible: false,
  scopeWhite: 1,
  displayRevision: 0,
  activeWaveformChannel: 'luma',
  waveformHeight: 220,
  scopesFollowMask: false,

  isSliderDragging: false,
  influence: null,
  softProof: null,
  softProofError: null,
  clippingPreview: null,
  spotsViewFor: null,
  spotsThreshold: DEFAULT_SPOTS_THRESHOLD,
  speedEditTarget: null,
  isSpeedEditActive: false,
  interactivePatch: null,
  activeMaskContainerId: null,
  activeMaskId: null,
  activeAiPatchContainerId: null,
  activeAiSubMaskId: null,

  zoom: 1,
  zoomRequest: null,
  displaySize: { width: 0, height: 0 },
  baseRenderSize: {
    width: 0,
    height: 0,
    offsetX: 0,
    offsetY: 0,
    containerWidth: 0,
    containerHeight: 0,
    renderScale: 0,
  },
  originalSize: { width: 0, height: 0 },

  isRotationActive: false,
  overlayMode: 'thirds',
  overlayRotation: 0,
  isStraightenActive: false,
  isAutoStraightening: false,
  isWbPickerActive: false,
  wbPickerMaskId: null,
  mixerPickerProperty: null,
  isPointColorPickerActive: false,
  pointColorPickerMaskId: null,
  isDefringePickerActive: false,
  selectedPointColorId: null,
  isRelightPickerActive: false,
  activeRelightLightId: null,
  activeCenterMarker: null,
  keyPickerMaskId: null,
  isGuidedPerspectiveActive: false,
  liveRotation: null,
  cropSessionSnapshot: null,

  copiedSectionAdjustments: null,
  copiedMask: null,
  brushSettings: { size: 100, feather: 50, tool: ToolType.Brush },
  copiedAdjustments: null,
  copiedAdjustmentDefaults: null,
  imageDefaults: null,

  isGeneratingAiMask: false,
  isAIConnectorConnected: false,
  isGeneratingAi: false,
  aiDenoiseProgress: {},
  aiBaseRevision: 0,
  aiUpscaleProgress: {},
  aiShakeReductionProgress: {},
  isMaskControlHovered: false,
  maskHover: null,
  isMaskOverlayHidden: false,
  isMaskShapeDragging: false,
  wgpuPhase: 'hidden',
  patchesSentToBackend: new Map<string, unknown>(),
  shownBoxes: {},

  setEditor: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),

  pushHistory: (newAdj, label) => {
    pendingStep = null;
    set((state) => {
      const newHistory = state.history.slice(0, state.historyIndex + 1);
      const newLabels = state.historyLabels.slice(0, state.historyIndex + 1);
      const newSteps = state.historySteps.slice(0, state.historyIndex + 1);
      const details =
        typeof label === 'object' && label
          ? label
          : {
              ...describeHistoryChange(state.history[state.historyIndex] ?? INITIAL_ADJUSTMENTS, newAdj, 'user'),
              ...(label ? { label } : {}),
            };
      newLabels.push(details.label);
      const historyDetails = state.historyDetails.slice(0, state.historyIndex + 1);
      historyDetails.push(withStepId(details));
      newHistory.push(newAdj);
      newSteps.push({ time: Date.now() });
      if (newHistory.length > MAX_HISTORY) {
        newHistory.shift();
        newLabels.shift();
        newSteps.shift();
        historyDetails.shift();
      }
      return {
        history: newHistory,
        historyLabels: newLabels,
        historySteps: newSteps,
        historyDetails,
        historyIndex: newHistory.length - 1,
      };
    });
  },

  undo: () => {
    debouncedSetHistory.flush();
    if (undoPendingStroke(get().history[historyTarget(get())])) return;
    showHistoryEntry(historyTarget(get()) - 1);
  },

  redo: () => {
    debouncedSetHistory.flush();
    showHistoryEntry(historyTarget(get()) + 1);
  },

  resetHistory: (initialState, path) => {
    debouncedSetHistory.cancel();
    startHistory();
    if (path !== undefined) historyPath = path;
    const restored = path ? restoreStoredHistory(path, initialState) : null;
    resettingHistory = true;
    set((state) => ({
      ...(state.compareStep?.kind === 'history' ? withoutCompareStep(state) : {}),
      ...(restored ?? freshHistory(initialState)),
      adjustments: initialState,
      ...(state.cropSessionSnapshot
        ? {
            cropSessionSnapshot: {
              path: state.selectedImage?.path ?? null,
              geometry: pickCropGeometry(initialState),
            },
          }
        : {}),
    }));
    resettingHistory = false;
    adoptPendingStrokes(historyPath, get().history, initialState);
  },

  stashHistory: () => {
    debouncedSetHistory.flush();
    startHistory();
    if (!historyPath) return;
    const { history, historyDetails, historyLabels, historySteps, historyIndex } = get();
    storedHistories.delete(historyPath);
    if (history.length > 1) {
      storedHistories.set(historyPath, { history, historyDetails, historyLabels, historySteps, historyIndex });
      if (storedHistories.size > MAX_STORED_HISTORIES) {
        storedHistories.delete(storedHistories.keys().next().value!);
      }
    }
    historyPath = null;
  },

  goToHistoryIndex: (index) => {
    debouncedSetHistory.flush();
    showHistoryEntry(index);
  },

  dispatchReferenceView: (command) =>
    set((state) => {
      const referenceView = reduceReferenceView(state.referenceView, command);
      if (command.type === 'close-chooser') return { referenceView };
      if (command.type === 'set-wipe-position')
        return { referenceView, splitPosition: referenceView.wipePosition / 100 };
      if (command.type === 'swap-wipe-sides') return { referenceView };
      return {
        referenceView,
        compareView: referenceView.mode === 'off' ? 'off' : referenceView.mode === 'wipe' ? 'vertical' : 'sideBySide',
        compareStep: null,
        showOriginal: false,
        previewOverride: null,
      };
    }),
}));

useEditorStore.subscribe((state, previous) => {
  if (state.adjustments !== previous.adjustments) pendingStep = null;
});

export const canvasToolActive = (state: EditorState) =>
  state.isWbPickerActive ||
  state.isRelightPickerActive ||
  state.activeCenterMarker !== null ||
  state.mixerPickerProperty !== null ||
  state.isDefringePickerActive ||
  state.keyPickerMaskId !== null ||
  state.isStraightenActive;

export const cancelCanvasTool = (): boolean => {
  const state = useEditorStore.getState();
  const isActive = canvasToolActive(state);
  if (isActive) state.setEditor({ ...canvasToolState(), isStraightenActive: false });
  return isActive;
};
