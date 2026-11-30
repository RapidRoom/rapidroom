import { RefObject } from 'react';
import { describeHistoryChange, sameAdjustmentValue, type HistoryDetails } from '../utils/editHistory';
import { create } from 'zustand';
import debounce from 'lodash.debounce';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { Invokes } from '../types/invokes';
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
import {
  DEFAULT_REFERENCE_VIEW_STATE,
  ReferenceViewCommand,
  ReferenceViewState,
  reduceReferenceView,
} from '../utils/referenceView';
import { getCroppedDimensions } from '../utils/cropUtils';
import { getDevicePixelRatio } from '../utils/displayScale';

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
  historyPath: string | null;
  photoHistories: ReadonlyMap<string, PhotoHistory>;

  // Previews & Overlays
  finalPreviewUrl: string | null;
  uncroppedAdjustedPreviewUrl: string | null;
  previewRenderVersion: number;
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

  // Interaction State
  isSliderDragging: boolean;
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
  isGeneratingAiMask: boolean;
  isGeneratingAi: boolean;
  aiDenoiseProgress: Record<string, number>;
  aiUpscaleProgress: Record<string, number>;
  isAIConnectorConnected: boolean;
  wgpuPhase: WgpuPhase;
  patchesSentToBackend: Set<string>;

  // Clipboard
  copiedSectionAdjustments: any | null;
  copiedMask: MaskContainer | null;
  copiedAdjustments: Partial<Adjustments> | null;
  copiedAdjustmentDefaults: { adjustments: Partial<Adjustments>; defaults: Adjustments } | null;
  copiedAdjustmentsDefaults: Adjustments | null;
  imageDefaults: ImageDefaults | null;

  // Actions
  setEditor: (updater: Partial<EditorState> | ((state: EditorState) => Partial<EditorState>)) => void;
  pushHistory: (newAdjustments: Adjustments, details?: HistoryDetails | string) => void;
  undo: () => void;
  redo: () => void;
  resetHistory: (initialState: Adjustments, path?: string | null) => void;
  saveHistory: () => void;
  restoreHistory: (initialState: Adjustments, options?: { keepSavedOnMismatch?: boolean }) => void;
  stashHistory: () => void;
  goToHistoryIndex: (index: number) => void;
  dispatchReferenceView: (command: ReferenceViewCommand) => void;
}

interface PhotoHistory {
  history: Adjustments[];
  historyDetails: Array<HistoryDetails | null>;
  historyIndex: number;
}

const MAX_PHOTO_HISTORIES = 50;

const rememberPhotoHistory = (
  photoHistories: ReadonlyMap<string, PhotoHistory>,
  path: string,
  photoHistory: PhotoHistory,
) => {
  const next = new Map(photoHistories);
  next.delete(path);
  next.set(path, photoHistory);
  if (next.size > MAX_PHOTO_HISTORIES) {
    const oldest = next.keys().next().value;
    if (oldest !== undefined) next.delete(oldest);
  }
  return next;
};

export const croppedImageSize = (
  image: { width: number; height: number } | null | undefined,
  orientationSteps: number | undefined,
  crop: Adjustments['crop'],
): ImageDimensions | null =>
  image?.width && image?.height ? getCroppedDimensions(image.width, image.height, orientationSteps || 0, crop) : null;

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

export const debouncedSetHistory = debounce((newAdj: Adjustments, label?: string) => {
  if (label) useEditorStore.getState().pushHistory(newAdj, label);
  else useEditorStore.getState().pushHistory(newAdj);
}, 500);

export const debouncedSave = debounce((path: string, adjustmentsToSave: Adjustments) => {
  invoke(Invokes.SaveMetadataAndUpdateThumbnail, { path, adjustments: adjustmentsToSave }).catch((err) => {
    console.error('Auto-save failed:', err);
    toast.error(`Failed to save changes: ${err}`);
  });
}, 300);

type CanvasToolState = Pick<
  EditorState,
  'isWbPickerActive' | 'isRelightPickerActive' | 'activeCenterMarker' | 'mixerPickerProperty' | 'keyPickerMaskId'
>;

export const canvasToolState = (activeTool: Partial<CanvasToolState> = {}): CanvasToolState => ({
  isWbPickerActive: false,
  isRelightPickerActive: false,
  activeCenterMarker: null,
  mixerPickerProperty: null,
  keyPickerMaskId: null,
  ...activeTool,
});

export const useEditorStore = create<EditorState>((set, get) => ({
  selectedImage: null,
  adjustments: INITIAL_ADJUSTMENTS,
  previewOverride: null,
  history: [INITIAL_ADJUSTMENTS],
  historyDetails: [null],
  historyIndex: 0,
  historyPath: null,
  photoHistories: new Map(),

  finalPreviewUrl: null,
  uncroppedAdjustedPreviewUrl: null,
  previewRenderVersion: 0,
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

  isSliderDragging: false,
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
  copiedAdjustmentsDefaults: null,
  imageDefaults: null,

  isGeneratingAiMask: false,
  isAIConnectorConnected: false,
  isGeneratingAi: false,
  aiDenoiseProgress: {},
  aiUpscaleProgress: {},
  isMaskControlHovered: false,
  wgpuPhase: 'hidden',
  patchesSentToBackend: new Set<string>(),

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
      historyDetails.push(recorded);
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

  resetHistory: (initialState, path) =>
    set((state) => {
      const fresh = () => {
        const photoHistories = new Map(state.photoHistories);
        const clearPath = path === undefined ? (state.selectedImage?.path ?? null) : path;
        if (clearPath) photoHistories.delete(clearPath);
        return {
          history: [initialState],
          historyDetails: [null],
          historyIndex: 0,
          historyPath: path === undefined ? (state.selectedImage?.path ?? null) : path,
          adjustments: initialState,
          photoHistories,
          ...(state.cropSessionSnapshot
            ? {
                cropSessionSnapshot: {
                  path: path === undefined ? (state.selectedImage?.path ?? null) : path,
                  geometry: pickCropGeometry(initialState),
                },
              }
            : {}),
        };
      };
      if (typeof path === 'string') {
        const saved = state.photoHistories.get(path);
        if (saved && sameAdjustmentValue(saved.history[saved.historyIndex], initialState)) {
          return {
            ...saved,
            historyPath: path,
            adjustments: initialState,
            photoHistories: rememberPhotoHistory(state.photoHistories, path, saved),
            ...(state.cropSessionSnapshot
              ? {
                  cropSessionSnapshot: {
                    path,
                    geometry: pickCropGeometry(initialState),
                  },
                }
              : {}),
          };
        }
      }
      return fresh();
    }),

  saveHistory: () =>
    set((state) => {
      const path = state.selectedImage?.path;
      if (!path || state.historyPath !== path) return state;
      return {
        photoHistories: rememberPhotoHistory(state.photoHistories, path, {
          history: [...state.history],
          historyDetails: [...state.historyDetails],
          historyIndex: state.historyIndex,
        }),
      };
    }),

  restoreHistory: (initialState, { keepSavedOnMismatch = false } = {}) =>
    set((state) => {
      const path = state.selectedImage?.path;
      const saved = path ? state.photoHistories.get(path) : undefined;
      if (path && saved && sameAdjustmentValue(saved.history[saved.historyIndex], initialState)) {
        return {
          ...saved,
          historyPath: path,
          adjustments: initialState,
          photoHistories: rememberPhotoHistory(state.photoHistories, path, saved),
        };
      }
      const fresh = { history: [initialState], historyDetails: [null], historyIndex: 0 };
      return {
        ...fresh,
        historyPath: path ?? null,
        adjustments: initialState,
        photoHistories:
          path && !keepSavedOnMismatch ? rememberPhotoHistory(state.photoHistories, path, fresh) : state.photoHistories,
      };
    }),

  stashHistory: () => {
    debouncedSetHistory.flush();
    set((state) => {
      const path = state.historyPath ?? state.selectedImage?.path;
      if (!path) return state;
      return {
        photoHistories: rememberPhotoHistory(state.photoHistories, path, {
          history: [...state.history],
          historyDetails: [...state.historyDetails],
          historyIndex: state.historyIndex,
        }),
      };
    });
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
