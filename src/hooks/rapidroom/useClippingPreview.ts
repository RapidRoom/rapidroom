import { useEffect } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import {
  ClippingPreviewAction,
  ClippingPreviewState,
  ClippingPreviewTarget,
  INITIAL_CLIPPING_PREVIEW_STATE,
  activeClippingPreview,
  altShowsClipping,
  clippingTargetOf,
  reduceClippingPreview,
  sameClippingPreview,
} from '../../utils/rapidroom/clippingPreview';

// Activates Lightroom-style clipping preview while Alt is held during a drag on
// Exposure, Highlights, Whites (highlights mode) or Shadows, Blacks (shadows mode).
// Supports both Alt+drag and drag-then-Alt (for Linux WMs that intercept Alt+drag).
export function useClippingPreview(enabled: boolean) {
  useEffect(() => {
    const show = (target: ClippingPreviewTarget | null) => {
      const { clippingPreview, setEditor } = useEditorStore.getState();
      if (!sameClippingPreview(clippingPreview, target)) {
        setEditor({ clippingPreview: target });
      }
    };

    if (!enabled) {
      show(null);
      return;
    }

    let machine: ClippingPreviewState = INITIAL_CLIPPING_PREVIEW_STATE;
    const dispatch = (action: ClippingPreviewAction) => {
      const next = reduceClippingPreview(machine, action);
      if (next === machine) return;
      machine = next;
      show(activeClippingPreview(machine));
    };

    const startDrag = (target: EventTarget | null, altHeld: boolean) => {
      const clippingTarget = clippingTargetOf(target);
      if (!clippingTarget) return;
      dispatch({ type: 'dragStart', target: clippingTarget, altHeld });
    };

    const onPointerDown = (event: PointerEvent) => {
      if (event.pointerType === 'mouse' && event.button !== 0) return;
      startDrag(event.target, altShowsClipping(event));
    };

    const onMouseDown = (event: MouseEvent) => {
      if (event.button !== 0 || machine.dragging !== null) return;
      startDrag(event.target, altShowsClipping(event));
    };

    const onPointerMove = (event: PointerEvent) => {
      if (machine.dragging === null && !machine.altHeld) return;
      dispatch({ type: 'pointerMove', altHeld: altShowsClipping(event) });
    };

    const onDragEnd = () => {
      dispatch({ type: 'dragEnd' });
    };

    const onKeyDown = (event: KeyboardEvent) => {
      dispatch({ type: 'keyDown', key: event.key, altHeld: altShowsClipping(event) });
      if (event.key === 'Alt' && activeClippingPreview(machine) && !event.shiftKey) {
        event.preventDefault();
      }
    };

    const onKeyUp = (event: KeyboardEvent) => {
      dispatch({ type: 'keyUp', key: event.key, altHeld: altShowsClipping(event) });
    };

    const onBlur = () => {
      dispatch({ type: 'blur' });
    };

    const onVisibilityChange = () => {
      if (document.hidden) dispatch({ type: 'blur' });
    };

    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('mousedown', onMouseDown, true);
    window.addEventListener('pointermove', onPointerMove, true);
    window.addEventListener('pointerup', onDragEnd, true);
    window.addEventListener('pointercancel', onDragEnd, true);
    window.addEventListener('mouseup', onDragEnd, true);
    window.addEventListener('touchend', onDragEnd, true);
    window.addEventListener('touchcancel', onDragEnd, true);
    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    window.addEventListener('blur', onBlur);
    document.addEventListener('visibilitychange', onVisibilityChange);

    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('mousedown', onMouseDown, true);
      window.removeEventListener('pointermove', onPointerMove, true);
      window.removeEventListener('pointerup', onDragEnd, true);
      window.removeEventListener('pointercancel', onDragEnd, true);
      window.removeEventListener('mouseup', onDragEnd, true);
      window.removeEventListener('touchend', onDragEnd, true);
      window.removeEventListener('touchcancel', onDragEnd, true);
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('keyup', onKeyUp, true);
      window.removeEventListener('blur', onBlur);
      document.removeEventListener('visibilitychange', onVisibilityChange);
      show(null);
    };
  }, [enabled]);
}
