import { useEditorStore } from '../store/useEditorStore';
import { Adjustments } from './adjustments';

export const PRESET_HOVER_INTENT_DELAY_MS = 150;
// Matches the hover preview's own leave delay, which this controller replaces.
export const PRESET_HOVER_LEAVE_DELAY_MS = 150;

export interface HoverPreviewController<T> {
  show(build: T | null): void;
  leave(): void;
}

// Starts a preview only after the pointer rests on a row. The leave timer is ours, not the base
// hook's: the base clears its preview on leave, so moving A -> B would flash the original in between.
// Here the preview on A stays until B's own preview replaces it.
export function createDelayedHoverPreview<T>(
  base: Pick<HoverPreviewController<T>, 'show'>,
  delayMs: number = PRESET_HOVER_INTENT_DELAY_MS,
  leaveDelayMs: number = PRESET_HOVER_LEAVE_DELAY_MS,
): HoverPreviewController<T> & { cancel(): void } {
  let enterTimer: ReturnType<typeof setTimeout> | null = null;
  let leaveTimer: ReturnType<typeof setTimeout> | null = null;

  const cancelEnter = () => {
    if (enterTimer !== null) {
      clearTimeout(enterTimer);
      enterTimer = null;
    }
  };

  const cancel = () => {
    cancelEnter();
    if (leaveTimer !== null) {
      clearTimeout(leaveTimer);
      leaveTimer = null;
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
    cancelEnter();
    if (leaveTimer !== null) return;
    leaveTimer = setTimeout(() => {
      leaveTimer = null;
      base.show(null);
    }, leaveDelayMs);
  };

  return { show, leave, cancel };
}

// A preset hover preview only ever sets previewOverride: adjustments, history and sidecars stay untouched.
// It remembers the override it set, so it never clears one owned by the compare view or a LUT preview.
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
