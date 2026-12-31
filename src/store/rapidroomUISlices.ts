import { invoke } from '@tauri-apps/api/core';
import type { StoreApi } from 'zustand';
import { Invokes } from '../types/invokes';
import { Panel } from '../types/ui';
import type { UIState } from './useUIStore';

const PRESET_SEARCH_FOCUS_REQUEST_TTL_MS = 1000;

type LightsOutMode = 'off' | 'dim' | 'black';

export interface DenoiseModalState {
  isOpen: boolean;
  isProcessing: boolean;
  previewBase64: string | null;
  originalBase64?: string | null;
  error: string | null;
  targetPaths: string[];
  progressMessage: string | null;
  isRaw: boolean;
  jobId: number | null;
  isSaving?: boolean;
  /** The preview shown has been written to disk. */
  isSaved?: boolean;
}

export interface DenoiseCompleteEvent {
  denoised: string;
  jobId: number;
  original?: string | null;
}

export interface DenoiseErrorEvent {
  jobId: number;
  message: string;
}

export interface DenoiseProgressEvent {
  jobId: number;
  message: string;
}

export type ActiveDenoiseEvent = DenoiseCompleteEvent | DenoiseErrorEvent | DenoiseProgressEvent;

export function isActiveDenoiseEventFor(
  denoiseModalState: DenoiseModalState,
  payload: unknown,
): payload is ActiveDenoiseEvent {
  const { isOpen, isProcessing, jobId } = denoiseModalState;
  return (
    isOpen &&
    isProcessing &&
    jobId !== null &&
    typeof payload === 'object' &&
    payload !== null &&
    (payload as { jobId?: unknown }).jobId === jobId
  );
}

export interface RapidRoomUIState {
  instagramExportRequest: number | null;
  lightsOutMode: LightsOutMode;
  bottomDockHeight: number;
  bottomDockExpanded: boolean;
  toggleDockHeight: () => void;
  terminalSupported: boolean;
  lightroomImportCatalog: string | null;
  denoiseModalState: DenoiseModalState;
  denoiseRun: number;
  openDenoiseModal: (paths: string[], isRaw: boolean) => void;
  closeDenoiseModal: () => void;
  presetCreationRequested: boolean;
  presetSearchFocusRequest: number;
  requestPresetSearchFocus: () => void;
  focusPeaking: boolean;
  afPoints: boolean;
  cycleLightsOut: (direction?: 1 | -1) => void;
}

export function discardDenoiseJob(jobId: number | null) {
  if (jobId !== null) invoke(Invokes.CancelDenoise, { jobId }).catch(console.error);
}

export function createRapidRoomSlices(
  set: StoreApi<UIState>['setState'],
  get: StoreApi<UIState>['getState'],
): RapidRoomUIState {
  return {
    instagramExportRequest: null,
    lightsOutMode: 'off',
    bottomDockHeight: 240,
    bottomDockExpanded: false,
    toggleDockHeight: () => {
      const state = get();
      const panel = state.activePanels.bottom ?? state.panelLayout.bottom[0];
      if (!panel) return;
      set({ bottomDockExpanded: !state.bottomDockExpanded, activePanels: { ...state.activePanels, bottom: panel } });
    },
    terminalSupported: false,
    lightroomImportCatalog: null,
    denoiseModalState: {
      isOpen: false,
      isProcessing: false,
      previewBase64: null,
      error: null,
      targetPaths: [],
      progressMessage: null,
      isRaw: false,
      jobId: null,
    },
    denoiseRun: 0,
    openDenoiseModal: (paths, isRaw) =>
      set((state) => {
        if (state.denoiseModalState.isProcessing) return state;
        discardDenoiseJob(state.denoiseModalState.jobId);
        return {
          denoiseModalState: {
            isOpen: true,
            isProcessing: false,
            previewBase64: null,
            originalBase64: null,
            error: null,
            targetPaths: paths,
            progressMessage: null,
            isRaw,
            jobId: null,
          },
        };
      }),
    closeDenoiseModal: () =>
      set((state) => {
        discardDenoiseJob(state.denoiseModalState.jobId);
        return {
          denoiseModalState: {
            ...state.denoiseModalState,
            isOpen: false,
            isProcessing: false,
            previewBase64: null,
            originalBase64: null,
            error: null,
            progressMessage: null,
            jobId: null,
          },
        };
      }),
    presetCreationRequested: false,
    presetSearchFocusRequest: 0,
    requestPresetSearchFocus: () => {
      get().setPanel(Panel.Presets);
      const request = get().presetSearchFocusRequest + 1;
      set({ presetSearchFocusRequest: request });
      // A search box that is not mounted never consumes the request; expire it so that opening
      // the panel later does not grab the keyboard.
      setTimeout(() => {
        if (get().presetSearchFocusRequest === request) set({ presetSearchFocusRequest: 0 });
      }, PRESET_SEARCH_FOCUS_REQUEST_TTL_MS);
    },
    focusPeaking: false,
    afPoints: false,
    cycleLightsOut: (direction = 1) =>
      set((state) => {
        const modes: LightsOutMode[] = ['off', 'dim', 'black'];
        const currentIndex = modes.indexOf(state.lightsOutMode);
        return { lightsOutMode: modes[(currentIndex + direction + modes.length) % modes.length] };
      }),
  };
}
