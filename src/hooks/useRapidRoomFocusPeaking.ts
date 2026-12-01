import { useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useEditorStore } from '../store/useEditorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import type { SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { prepareAdjustmentsPayload } from '../utils/backendPayload';

// What the focus map depends on beyond the photo: lens and perspective corrections.
// Framing (crop, rotation, flips) is followed directly on the GPU display without rebuilding the map.
export const FOCUS_MAP_WARP_KEYS = [
  'lensDistortionAmount',
  'lensDistortionEnabled',
  'lensTcaAmount',
  'lensTcaEnabled',
  'lensProfileMaker',
  'lensProfileModel',
  'transformAutoCrop',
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

export function focusMapWarpSignature(adjustments: Record<string, unknown>): string {
  return JSON.stringify(FOCUS_MAP_WARP_KEYS.map((key) => adjustments[key] ?? null));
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
  const focusMapWarp = useMemo(() => focusMapWarpSignature(adjustments), [adjustments]);
  const focusMapRequested = useRef<string | null>(null);

  useEffect(() => {
    const path = selectedImage?.path;
    if (!focusPeaking || !path || !selectedImage?.isReady || isProgramCanvas || useWgpuRenderer === false) {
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
  }, [focusPeaking, selectedImage?.path, selectedImage?.isReady, isProgramCanvas, useWgpuRenderer, focusMapWarp]);

  return { focusPeaking: focusPeaking && !isProgramCanvas, focusPeakingSensitivity };
}
