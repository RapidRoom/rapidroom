import { useEffect, useRef } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import type { MaskAdjustments } from '../../utils/adjustments';
import { isMaskLookDefault, overlayHiddenAfter, type MaskLookSeen } from '../../utils/rapidroom/maskOverlayAutoOff';

// Hides the chosen mask's overlay when its own sliders give it an edit, and shows it again when
// they are reset or a mask with no edit is chosen (Greycard's rule, see maskOverlayAutoOff.ts).
// The eye button and O show or hide it by hand.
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
}
