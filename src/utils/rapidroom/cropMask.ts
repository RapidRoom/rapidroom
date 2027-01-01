import { create } from 'zustand';
import { useSettingsStore } from '../../store/useSettingsStore';

/** How strong the black cover outside the crop frame is, in percent. 0 is off. */
export const DEFAULT_CROP_MASK = 50;

// Lightroom offers the cover as a list of percentages.
export const CROP_MASK_STEPS = [100, 75, 50, 25, 0];

const SAVE_DELAY_MS = 300;

// The value under the pointer. Settings are saved, and the app is drawn again for them, only when it rests.
const useLiveCropMask = create<{ value: number | null }>(() => ({ value: null }));

let saveTimer: ReturnType<typeof setTimeout> | undefined;

const asPercent = (value: unknown) =>
  typeof value === 'number' && Number.isFinite(value)
    ? Math.max(0, Math.min(100, Math.round(value)))
    : DEFAULT_CROP_MASK;

export const useCropMask = () => {
  const live = useLiveCropMask((s) => s.value);
  const saved = useSettingsStore((s) => s.appSettings?.cropMaskOpacity);
  return live ?? asPercent(saved);
};

export const getCropMask = () =>
  useLiveCropMask.getState().value ?? asPercent(useSettingsStore.getState().appSettings?.cropMaskOpacity);

export const setCropMask = (value: number) => {
  useLiveCropMask.setState({ value: asPercent(value) });
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    const cropMaskOpacity = getCropMask();
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (!appSettings) return;
    void handleSettingsChange({ ...appSettings, cropMaskOpacity });
    useLiveCropMask.setState({ value: null });
  }, SAVE_DELAY_MS);
};
