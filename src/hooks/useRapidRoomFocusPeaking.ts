import { useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { useEditorStore } from '../store/useEditorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import type { SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { prepareAdjustmentsPayload } from '../utils/backendPayload';

// What the focus map depends on beyond the photo: lens and perspective corrections.
// Framing (crop, rotation, flips) is followed directly on the GPU display without rebuilding the map.
const FOCUS_MAP_WARP_KEYS = [
  'autoLateralCa',
  'cameraLensCorrectionVersion',
  'guidedPerspective',
  'lensCorrectionMode',
  'lensDistortionAmount',
  'lensDistortionEnabled',
  'lensDistortionParams',
  'lensMaker',
  'lensModel',
  'lensNoZoomOut',
  'lensTcaAmount',
  'lensTcaEnabled',
  'lensVignetteAmount',
  'lensVignetteEnabled',
  'transformAspect',
  'transformDistortion',
  'transformHorizontal',
  'transformRotate',
  'transformScale',
  'transformVertical',
  'transformXOffset',
  'transformYOffset',
] as const;

export const DEFAULT_FOCUS_PEAKING_SENSITIVITY = 0.5;
export const FOCUS_MAP_WARP_DEBOUNCE_MS = 400;

function focusMapWarpSignature(adjustments: Record<string, unknown>): string {
  return JSON.stringify(FOCUS_MAP_WARP_KEYS.map((key) => adjustments[key] ?? null));
}

export function isFocusPeakingRendererEnabled(useWgpuRenderer: boolean | undefined, osPlatform: string): boolean {
  if (osPlatform === 'android') return false;
  if (useWgpuRenderer !== undefined) return useWgpuRenderer;
  return osPlatform !== 'linux';
}

export function toggleFocusPeaking() {
  const { appSettings, osPlatform } = useSettingsStore.getState();
  if (!isFocusPeakingRendererEnabled(appSettings?.useWgpuRenderer, osPlatform)) {
    useUIStore.setState({ focusPeaking: false });
    toast.info(i18n.t('editor.focusPeakingNeedsWgpu'));
    return false;
  }
  const next = !useUIStore.getState().focusPeaking;
  useUIStore.setState({ focusPeaking: next });
  return next;
}

export function useRapidRoomFocusPeaking(
  selectedImage: SelectedImage | null,
  adjustments: Record<string, unknown>,
  isProgramCanvas: boolean,
) {
  const focusPeaking = useUIStore((s) => s.focusPeaking);
  const focusPeakingSensitivity = useSettingsStore(
    (s) => s.appSettings?.focusPeakingSensitivity ?? DEFAULT_FOCUS_PEAKING_SENSITIVITY,
  );
  const useWgpuRenderer = useSettingsStore((s) => s.appSettings?.useWgpuRenderer);
  const osPlatform = useSettingsStore((s) => s.osPlatform);
  const rendererEnabled = isFocusPeakingRendererEnabled(useWgpuRenderer, osPlatform);
  const focusMapWarp = useMemo(() => focusMapWarpSignature(adjustments), [adjustments]);
  const focusMapRequested = useRef<string | null>(null);

  useEffect(() => {
    const path = selectedImage?.path;
    if (!focusPeaking || !path || !selectedImage?.isReady || isProgramCanvas || !rendererEnabled) {
      focusMapRequested.current = null;
      return;
    }
    const firstForThisPhoto = focusMapRequested.current !== path;
    focusMapRequested.current = path;
    const timer = setTimeout(
      () => {
        const { payload } = prepareAdjustmentsPayload(useEditorStore.getState().adjustments);
        invoke(Invokes.ComputeFocusMap, { path, jsAdjustments: payload }).catch((error) =>
          console.warn('Could not build the focus map:', error),
        );
      },
      firstForThisPhoto ? 0 : FOCUS_MAP_WARP_DEBOUNCE_MS,
    );
    return () => clearTimeout(timer);
  }, [focusPeaking, selectedImage?.path, selectedImage?.isReady, isProgramCanvas, rendererEnabled, focusMapWarp]);

  return { focusPeaking: focusPeaking && !isProgramCanvas && rendererEnabled, focusPeakingSensitivity };
}
