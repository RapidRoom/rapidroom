import { useEffect } from 'react';
import { useEditorStore } from '../../store/useEditorStore';
import {
  InfluenceTarget,
  altShowsInfluence,
  influenceTargetOf,
  sameInfluence,
} from '../../utils/rapidroom/influencePreview';
import { clippingTargetOf } from '../../utils/rapidroom/clippingPreview';

// Shows the affected areas of the control under the pointer while Alt is held.
// A control pressed with the pointer keeps the view until release, so a drag that
// leaves the slider or wheel goes on showing it.
export function useInfluencePreview(enabled: boolean) {
  useEffect(() => {
    const show = (target: InfluenceTarget | null) => {
      const { influence, setEditor } = useEditorStore.getState();
      if (!sameInfluence(influence, target)) setEditor({ influence: target });
    };
    if (!enabled) {
      show(null);
      return;
    }

    let altHeld = false;
    let hovered: InfluenceTarget | null = null;
    let pressed: InfluenceTarget | null = null;
    let clippingDragActive = false;
    let suppressAfterClippingDrag = false;
    const update = () => {
      if (clippingDragActive || suppressAfterClippingDrag) {
        show(null);
        return;
      }
      show(altHeld ? (pressed ?? hovered) : null);
    };

    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Alt' && event.key !== 'AltGraph') {
        altHeld = altShowsInfluence(event);
        if (!altHeld) suppressAfterClippingDrag = false;
        update();
        return;
      }
      const held = event.type === 'keydown' && altShowsInfluence(event);
      if (!held) suppressAfterClippingDrag = false;
      const target = pressed ?? hovered;
      if (
        event.key === 'Alt' &&
        held &&
        target &&
        !clippingDragActive &&
        !suppressAfterClippingDrag &&
        !event.shiftKey
      ) {
        event.preventDefault();
      }
      if (held === altHeld) return;
      altHeld = held;
      update();
    };
    const onPointerMove = (event: PointerEvent) => {
      const nextHovered = influenceTargetOf(event.target);
      if (suppressAfterClippingDrag && !sameInfluence(hovered, nextHovered)) {
        suppressAfterClippingDrag = false;
      }
      hovered = nextHovered;
      altHeld = altShowsInfluence(event);
      if (!altHeld) suppressAfterClippingDrag = false;
      update();
    };
    const onPointerDown = (event: PointerEvent) => {
      if (clippingTargetOf(event.target)) {
        clippingDragActive = true;
        suppressAfterClippingDrag = false;
        pressed = null;
        altHeld = altShowsInfluence(event);
        update();
        return;
      }
      pressed = influenceTargetOf(event.target);
      onPointerMove(event);
    };
    const onMouseDown = (event: MouseEvent) => {
      if (event.button !== 0 || clippingDragActive) return;
      if (clippingTargetOf(event.target)) {
        clippingDragActive = true;
        suppressAfterClippingDrag = false;
        pressed = null;
        altHeld = altShowsInfluence(event);
        update();
      }
    };
    const onPointerUp = (event: PointerEvent) => {
      if (clippingDragActive) {
        clippingDragActive = false;
        altHeld = altShowsInfluence(event);
        suppressAfterClippingDrag = altHeld;
        pressed = null;
        hovered = influenceTargetOf(event.target);
        update();
        return;
      }
      pressed = null;
      onPointerMove(event);
    };
    const onMouseUp = (event: MouseEvent) => {
      if (!clippingDragActive) return;
      clippingDragActive = false;
      altHeld = altShowsInfluence(event);
      suppressAfterClippingDrag = altHeld;
      pressed = null;
      hovered = influenceTargetOf(event.target);
      update();
    };
    const onBlur = () => {
      altHeld = false;
      pressed = null;
      clippingDragActive = false;
      suppressAfterClippingDrag = false;
      update();
    };

    window.addEventListener('keydown', onKey, true);
    window.addEventListener('keyup', onKey, true);
    window.addEventListener('pointermove', onPointerMove, true);
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('mousedown', onMouseDown, true);
    window.addEventListener('pointerup', onPointerUp, true);
    window.addEventListener('pointercancel', onPointerUp, true);
    window.addEventListener('mouseup', onMouseUp, true);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('keyup', onKey, true);
      window.removeEventListener('pointermove', onPointerMove, true);
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('mousedown', onMouseDown, true);
      window.removeEventListener('pointerup', onPointerUp, true);
      window.removeEventListener('pointercancel', onPointerUp, true);
      window.removeEventListener('mouseup', onMouseUp, true);
      window.removeEventListener('blur', onBlur);
      show(null);
    };
  }, [enabled]);
}
