import { useEffect, useMemo, useRef, type RefObject } from 'react';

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

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const release = () => {
      pressedRef.current = false;
    };
    const releaseOutside = (event: PointerEvent) => {
      if (!container.contains(event.target as Node)) release();
    };
    container.addEventListener('mouseleave', release);
    document.addEventListener('pointerdown', releaseOutside, true);
    window.addEventListener('blur', release);
    return () => {
      container.removeEventListener('mouseleave', release);
      document.removeEventListener('pointerdown', releaseOutside, true);
      window.removeEventListener('blur', release);
    };
  }, [containerRef]);

  return useMemo(
    () => ({
      press: () => {
        pressedRef.current = true;
      },
      release: () => {
        pressedRef.current = false;
      },
      hasFocus: () => pressedRef.current || (inputRef.current !== null && document.activeElement === inputRef.current),
    }),
    [inputRef],
  );
}
