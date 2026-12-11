import { useEffect, useRef } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import { videoKind } from '../../store/videoIntegration';
import type { MaskAdjustments } from '../../utils/adjustments';
import { isMaskLookDefault, overlayHiddenAfter, type MaskLookSeen } from '../../utils/rapidroom/maskOverlayAutoOff';

// The same rule as the app's shortcuts: a text field or a dialog owns the key, a switch or a
// slider that was just used does not.
const NON_TEXT_INPUT_TYPES = new Set(['checkbox', 'radio', 'range', 'button', 'submit', 'reset', 'color', 'file']);

const typing = () => {
  if (document.querySelector('[role="dialog"]')) return true;
  const field = document.activeElement?.closest('input,textarea,select,[contenteditable="true"]');
  return !!field && !(field instanceof HTMLInputElement && NON_TEXT_INPUT_TYPES.has(field.type));
};

export const toggleMaskOverlay = () =>
  useEditorStore.getState().setEditor((s) => ({ isMaskOverlayHidden: !s.isMaskOverlayHidden }));

// Hides the chosen mask's overlay when its own sliders give it an edit, and shows it again when
// they are reset or a mask with no edit is chosen (Greycard's rule, see maskOverlayAutoOff.ts).
// While the Masks panel is open, O shows or hides the overlay by hand.
export function useMaskOverlayAutoOff(
  id: string | undefined,
  adjustments: MaskAdjustments | undefined,
  opacity: number | undefined,
) {
  const seen = useRef<MaskLookSeen | null>(null);

  useEffect(() => {
    if (!id) {
      seen.current = null;
      return;
    }
    const now = { id, look: JSON.stringify(adjustments ?? {}), opacity: opacity ?? 100 };
    const before = seen.current;
    seen.current = now;
    const hidden = overlayHiddenAfter(before, now, !isMaskLookDefault(adjustments));
    if (hidden === null) return;
    const { isMaskOverlayHidden, setEditor } = useEditorStore.getState();
    if (isMaskOverlayHidden !== hidden) setEditor({ isMaskOverlayHidden: hidden });
  }, [id, adjustments, opacity]);

  // O needs a chosen mask (the switch is off without one), and in a video project it is the
  // timeline's Set Out key.
  useEffect(() => {
    if (!id) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.code !== 'KeyO' || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || e.repeat) return;
      if (e.defaultPrevented || videoKind() !== 'none' || typing()) return;
      e.preventDefault();
      toggleMaskOverlay();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [id]);
}
