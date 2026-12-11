import { useCallback, useEffect } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import { sameMaskHover, type MaskHoverTarget } from '../../utils/rapidroom/maskHover';

// Pointer handlers for a mask or shape row: while the pointer rests on it, the canvas paints
// that mask, or that shape alone, without changing the selection.
export function useMaskRowHover(containerId: string, subMaskId: string | null, disabled = false) {
  const show = useCallback(() => {
    if (disabled) return;
    const target: MaskHoverTarget = { containerId, subMaskId };
    const { maskHover, setEditor } = useEditorStore.getState();
    if (!sameMaskHover(maskHover, target)) setEditor({ maskHover: target });
  }, [containerId, subMaskId, disabled]);

  const hide = useCallback(() => {
    const { maskHover, setEditor } = useEditorStore.getState();
    if (sameMaskHover(maskHover, { containerId, subMaskId })) setEditor({ maskHover: null });
  }, [containerId, subMaskId]);

  useEffect(() => hide, [hide]);
  useEffect(() => {
    if (disabled) hide();
  }, [disabled, hide]);

  return { onMouseEnter: show, onMouseLeave: hide };
}
