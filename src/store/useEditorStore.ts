import { RefObject } from 'react';
import {
  describeHistoryChange,
  initialHistoryDetails,
  sameAdjustmentValue,
  withStepId,
  type HistoryDetails,
} from '../utils/editHistory';
import { create } from 'zustand';
import debounce from 'lodash.debounce';
import { Adjustments, INITIAL_ADJUSTMENTS, MaskContainer, CropGeometry, pickCropGeometry } from '../utils/adjustments';
import {
  SelectedImage,
  WaveformData,
  BrushSettings,
  HistogramData,
  OverlayMode,
  type SpeedEditTarget,
  type ImageDefaults,
} from '../types/editor';
import { CompareView } from '../types/settings';
import { ImageDimensions } from '../hooks/useImageRenderSize';
import { ToolType } from '../types/masks';
import { HslMixerProperty } from '../utils/hslMixer';
import type { InfluenceTarget } from '../utils/rapidroom/influencePreview';
import type { MaskHoverTarget } from '../utils/rapidroom/maskHover';
import type { PrintProfileOptions } from '../utils/rapidroom/printProfile';
import type { ClippingPreviewTarget } from '../utils/rapidroom/clippingPreview';
import {
  DEFAULT_REFERENCE_VIEW_STATE,
  ReferenceViewCommand,
  ReferenceViewState,
  reduceReferenceView,
} from '../utils/referenceView';
import { getCroppedDimensions } from '../utils/cropUtils';
import { getDevicePixelRatio } from '../utils/displayScale';
import type { SubjectBox } from '../utils/maskUtils';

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
  history: Adjustments[];
  historyDetails: Array<HistoryDetails | null>;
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
  originalPreview: { path: string; sourcePath?: string; error?: boolean; url: string | null } | null;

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
  mixerPickerProperty: HslMixerProperty | null;
  isPointColorPickerActive: boolean;
  pointColorPickerMaskId: string | null;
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
  isGeneratingAiMask: boolean;
  isGeneratingAi: boolean;
  aiDenoiseProgress: Record<string, number>;
  aiUpscaleProgress: Record<string, number>;
  aiShakeReductionProgress: Record<string, number>;
  isAIConnectorConnected: boolean;
  wgpuPhase: WgpuPhase;
  patchesSentToBackend: Set<string>;
  shownBoxes: Record<string, { from: string; box: SubjectBox }>;

  // Clipboard
  copiedSectionAdjustments: any | null;
  copiedMask: MaskContainer | null;
  copiedAdjustments: Partial<Adjustments> | null;
  copiedAdjustmentDefaults: { adjustments: Partial<Adjustments>; defaults: Adjustments } | null;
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

type StoredHistory = Pick<EditorState, 'history' | 'historyDetails' | 'historyIndex'>;

const MAX_STORED_HISTORIES = 20;
const storedHistories = new Map<string, StoredHistory>();
let historyPath: string | null = null;

const restoreStoredHistory = (path: string, initialState: Adjustments): StoredHistory | null => {
  const stored = storedHistories.get(path);
  if (!stored || !sameAdjustmentValue(stored.history[stored.historyIndex], initialState)) return null;
  storedHistories.delete(path);
  const history = [...stored.history];
  history[stored.historyIndex] = initialState;
  return { ...stored, history };
};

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

/** True while the open photo's own recipe has not arrived: `adjustments` still holds the previous photo's. */
export const isAwaitingRecipe = (state: Pick<EditorState, 'selectedImage'>) =>
  !!state.selectedImage && !state.selectedImage.isReady && historyPath !== state.selectedImage.path;

export const debouncedSetHistory = debounce((newAdj: Adjustments, label?: string) => {
  if (label) useEditorStore.getState().pushHistory(newAdj, label);
  else useEditorStore.getState().pushHistory(newAdj);
}, 500);

type CanvasToolState = Pick<
  EditorState,
  | 'isWbPickerActive'
  | 'isRelightPickerActive'
  | 'activeCenterMarker'
  | 'mixerPickerProperty'
  | 'isPointColorPickerActive'
  | 'keyPickerMaskId'
>;

export const canvasToolState = (activeTool: Partial<CanvasToolState> = {}): CanvasToolState => ({
  isWbPickerActive: false,
  isRelightPickerActive: false,
  activeCenterMarker: null,
  mixerPickerProperty: null,
  isPointColorPickerActive: false,
  keyPickerMaskId: null,
  ...activeTool,
});

export const useEditorStore = create<EditorState>((set, get) => ({
  selectedImage: null,
  adjustments: INITIAL_ADJUSTMENTS,
  previewOverride: null,
  history: [INITIAL_ADJUSTMENTS],
  historyDetails: [initialHistoryDetails()],
  historyIndex: 0,

  finalPreviewUrl: null,
  uncroppedAdjustedPreviewUrl: null,
  previewRenderVersion: 0,
  previewShowsInfluence: false,
  lastRenderedAdjustments: null,
  showOriginal: false,
  referenceView: DEFAULT_REFERENCE_VIEW_STATE,
  compareView: 'off',
  splitPosition: 0.5,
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
  mixerPickerProperty: null,
  isPointColorPickerActive: false,
  pointColorPickerMaskId: null,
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
  aiUpscaleProgress: {},
  aiShakeReductionProgress: {},
  isMaskControlHovered: false,
  maskHover: null,
  isMaskOverlayHidden: false,
  wgpuPhase: 'hidden',
  patchesSentToBackend: new Set<string>(),
  shownBoxes: {},

  setEditor: (updater) => set((state) => (typeof updater === 'function' ? updater(state) : updater)),

  pushHistory: (newAdj, details) =>
    set((state) => {
      const newHistory = state.history.slice(0, state.historyIndex + 1);
      const historyDetails = state.history
        .slice(0, state.historyIndex + 1)
        .map((_, index) => state.historyDetails[index] ?? null);
      newHistory.push(newAdj);
      const recorded =
        details && typeof details === 'object'
          ? details
          : {
              ...describeHistoryChange(
                state.history[state.historyIndex] ?? INITIAL_ADJUSTMENTS,
                newAdj,
                typeof details === 'string' && details.startsWith('AI:') ? 'assistant' : 'user',
              ),
              ...(typeof details === 'string' && details.trim() ? { label: details } : {}),
            };
      historyDetails.push(withStepId(recorded));
      if (newHistory.length > 50) {
        newHistory.shift();
        historyDetails.shift();
      }
      return { history: newHistory, historyDetails, historyIndex: newHistory.length - 1 };
    }),

  undo: () => {
    debouncedSetHistory.flush();
    set((state) => {
      if (state.historyIndex > 0) {
        const newIndex = state.historyIndex - 1;
        return { historyIndex: newIndex, adjustments: state.history[newIndex] };
      }
      return state;
    });
  },

  redo: () => {
    debouncedSetHistory.flush();
    set((state) => {
      if (state.historyIndex < state.history.length - 1) {
        const newIndex = state.historyIndex + 1;
        return { historyIndex: newIndex, adjustments: state.history[newIndex] };
      }
      return state;
    });
  },

  resetHistory: (initialState, path) => {
    debouncedSetHistory.cancel();
    if (path !== undefined) historyPath = path;
    const restored = path ? restoreStoredHistory(path, initialState) : null;
    set((state) => ({
      ...(restored ?? { history: [initialState], historyDetails: [initialHistoryDetails()], historyIndex: 0 }),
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
  },

  stashHistory: () => {
    debouncedSetHistory.flush();
    if (!historyPath) return;
    const { history, historyDetails, historyIndex } = get();
    storedHistories.delete(historyPath);
    if (history.length > 1) {
      storedHistories.set(historyPath, { history, historyDetails, historyIndex });
      if (storedHistories.size > MAX_STORED_HISTORIES) {
        storedHistories.delete(storedHistories.keys().next().value!);
      }
    }
    historyPath = null;
  },

  goToHistoryIndex: (index) => {
    debouncedSetHistory.flush();
    set((state) => {
      if (index >= 0 && index < state.history.length) {
        return { historyIndex: index, adjustments: state.history[index] };
      }
      return state;
    });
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
        showOriginal: false,
        previewOverride: null,
      };
    }),
}));

export const canvasToolActive = (state: EditorState) =>
  state.isWbPickerActive ||
  state.isRelightPickerActive ||
  state.activeCenterMarker !== null ||
  state.mixerPickerProperty !== null ||
  state.keyPickerMaskId !== null ||
  state.isStraightenActive;

export const cancelCanvasTool = (): boolean => {
  const state = useEditorStore.getState();
  const isActive = canvasToolActive(state);
  if (isActive) state.setEditor({ ...canvasToolState(), isStraightenActive: false });
  return isActive;
};
