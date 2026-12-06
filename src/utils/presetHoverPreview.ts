import { useEditorStore } from '../store/useEditorStore';
import { Adjustments } from './adjustments';

// A preset hover preview only ever sets previewOverride: adjustments, history and sidecars stay untouched.
// It remembers the override it set, so it never clears one owned by the compare view or a LUT preview.
export const PRESET_HOVER_INTENT_DELAY_MS = 150;

export interface HoverPreviewController<T> {
  show(build: T | null): void;
  leave(): void;
}

export function createDelayedHoverPreview<T>(
  base: HoverPreviewController<T>,
  delayMs: number = PRESET_HOVER_INTENT_DELAY_MS,
): HoverPreviewController<T> & { cancel(): void } {
  let enterTimer: ReturnType<typeof setTimeout> | null = null;

  const cancel = () => {
    if (enterTimer !== null) {
      clearTimeout(enterTimer);
      enterTimer = null;
    }
  };

  const show = (build: T | null) => {
    cancel();
    if (build === null) {
      base.show(null);
      return;
    }
    enterTimer = setTimeout(() => {
      enterTimer = null;
      base.show(build);
    }, delayMs);
  };

  const leave = () => {
    cancel();
    base.leave();
  };

  return { show, leave, cancel };
}

let hoverOverride: Adjustments | null = null;
const hoverPreviewClearers = new Set<() => void>();

export function registerHoverPreviewClearer(clear: () => void): () => void {
  hoverPreviewClearers.add(clear);
  return () => {
    hoverPreviewClearers.delete(clear);
  };
}

export function showPresetHoverPreview(presetAdjustments: Partial<Adjustments>): boolean {
  const { adjustments, previewOverride, showOriginal, isSliderDragging, setEditor } = useEditorStore.getState();
  if (showOriginal || isSliderDragging || (previewOverride && previewOverride !== hoverOverride)) {
    return false;
  }
  const override = { ...adjustments, ...presetAdjustments };
  hoverOverride = override;
  setEditor({ previewOverride: override });
  return true;
}

export function clearPresetHoverPreview() {
  hoverPreviewClearers.forEach((clear) => clear());
  const override = hoverOverride;
  if (!override) return;
  hoverOverride = null;
  const { previewOverride, setEditor } = useEditorStore.getState();
  if (previewOverride === override) setEditor({ previewOverride: null });
}
