import { useLayoutEffect, useRef } from 'react';

const GAP = 8;

/** Keeps an open menu that hangs from the right edge of its button inside the window; a long one scrolls. */
export function useMenuOnScreen(isOpen: boolean) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!isOpen) return;
    const fit = () => {
      const menu = ref.current;
      const anchor = menu?.parentElement?.getBoundingClientRect();
      if (!menu || !anchor) return;
      menu.style.marginRight = '';
      menu.style.maxHeight = '';
      menu.style.maxWidth = '';
      // In a portrait window, styles.css places the menu itself.
      if (getComputedStyle(menu).position === 'fixed') return;
      // The app's window can be narrower than the menu; set before its width is read.
      menu.style.maxWidth = `${window.innerWidth - 2 * GAP}px`;
      menu.style.marginRight = `${Math.min(0, anchor.right - menu.offsetWidth - GAP)}px`;
      menu.style.maxHeight = `${window.innerHeight - anchor.bottom - 2 * GAP}px`;
    };
    fit();
    window.addEventListener('resize', fit);
    return () => window.removeEventListener('resize', fit);
  }, [isOpen]);
  return ref;
}
