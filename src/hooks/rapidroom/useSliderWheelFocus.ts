import { useEffect, useMemo, useRef, type RefObject } from 'react';

/** A wheel gesture that started outside a slider still owns the wheel for this long. */
const SCROLL_LATCH_MS = 300;
/** Pixel-mode wheel travel for one step, so a touchpad's many small deltas do not race. */
const PIXELS_PER_STEP = 40;

// One listener for the whole window: where the previous wheel event went, and when.
let previousWheel = { time: 0, target: null as EventTarget | null };
let lastWheel = { time: 0, target: null as EventTarget | null };
let wheelListeners = 0;
const recordWheel = (event: WheelEvent) => {
  previousWheel = lastWheel;
  lastWheel = { time: event.timeStamp, target: event.target };
};

/**
 * Tells whether a slider has "the wheel": it has keyboard focus, or the pointer was
 * pressed on it and has not left since. Such a slider takes the plain mouse wheel; any
 * other needs Shift, so scrolling a panel is never hijacked by the slider under the pointer.
 */
export function useSliderWheelFocus(
  containerRef: RefObject<HTMLElement | null>,
  inputRef: RefObject<HTMLElement | null>,
) {
  const pressedRef = useRef(false);
  const pixelsRef = useRef(0);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const release = () => {
      pressedRef.current = false;
    };
    const releaseOutside = (event: PointerEvent) => {
      if (container.contains(event.target as Node)) return;
      release();
      // A press elsewhere may cancel its own mousedown (other sliders, the canvas), which
      // keeps the focus here; give the arrow keys and the wheel back explicitly.
      if (inputRef.current && document.activeElement === inputRef.current) inputRef.current.blur();
    };
    container.addEventListener('mouseleave', release);
    document.addEventListener('pointerdown', releaseOutside, true);
    window.addEventListener('blur', release);
    if (wheelListeners++ === 0) window.addEventListener('wheel', recordWheel, { capture: true, passive: true });
    return () => {
      container.removeEventListener('mouseleave', release);
      document.removeEventListener('pointerdown', releaseOutside, true);
      window.removeEventListener('blur', release);
      if (--wheelListeners === 0) window.removeEventListener('wheel', recordWheel, { capture: true });
    };
  }, [containerRef, inputRef]);

  return useMemo(
    () => ({
      press: () => {
        pressedRef.current = true;
      },
      release: () => {
        pressedRef.current = false;
      },
      hasFocus: () => pressedRef.current || (inputRef.current !== null && document.activeElement === inputRef.current),
      /** True while a wheel gesture that began outside this slider is still going (the panel scrolled it under the pointer). */
      midScroll: (event: WheelEvent) => {
        const container = containerRef.current;
        const { time, target } = previousWheel;
        if (!container || !(target instanceof Node) || event.timeStamp - time >= SCROLL_LATCH_MS) return false;
        const panel = container.closest('[data-slider-panel]') ?? document.body;
        return panel.contains(target) && !container.contains(target);
      },
      /** The step direction for this wheel event, or 0; pixel deltas smaller than a notch are summed first. */
      direction: (event: WheelEvent): 1 | -1 | 0 => {
        const delta = event.deltaY || event.deltaX;
        if (event.deltaMode !== WheelEvent.DOM_DELTA_PIXEL || Math.abs(delta) >= PIXELS_PER_STEP) {
          pixelsRef.current = 0;
          return delta > 0 ? -1 : delta < 0 ? 1 : 0;
        }
        if (Math.sign(pixelsRef.current) !== Math.sign(delta)) pixelsRef.current = 0;
        pixelsRef.current += delta;
        if (Math.abs(pixelsRef.current) < PIXELS_PER_STEP) return 0;
        const direction = pixelsRef.current > 0 ? -1 : 1;
        pixelsRef.current += direction * PIXELS_PER_STEP;
        return direction;
      },
    }),
    [containerRef, inputRef],
  );
}
