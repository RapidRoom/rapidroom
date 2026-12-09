import { useRef, type KeyboardEvent, type ReactNode, type UIEvent } from 'react';
import { motion, useIsPresent } from 'framer-motion';

const rowSelector = '[data-preset-list-row]';

// Virtual folders are not draggable, so dnd-kit marks them aria-disabled. They are still
// real rows: aria-expanded means the keyboard can land on them and toggle them.
const rowSkipped = (row: HTMLElement) =>
  row.getAttribute('aria-disabled') === 'true' && !row.hasAttribute('aria-expanded');

export function usePresetListKeyboard(onScroll: () => void, dragging: boolean) {
  const keyboardScrollTop = useRef<number | null>(null);

  return {
    onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
      const { target, currentTarget, key } = event;
      if (
        dragging ||
        event.defaultPrevented ||
        event.nativeEvent.isComposing ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey ||
        event.shiftKey ||
        !(target instanceof HTMLElement) ||
        !target.matches(rowSelector) ||
        target.closest('[inert]')
      )
        return;

      if (key === 'Enter' || key === ' ') {
        event.preventDefault();
        if (!event.repeat && !rowSkipped(target)) target.click();
      } else if (key === 'ArrowUp' || key === 'ArrowDown') {
        event.preventDefault();
        const rows = Array.from(currentTarget.querySelectorAll<HTMLElement>(rowSelector)).filter(
          (row) => !row.closest('[inert]') && (row === target || !rowSkipped(row)),
        );
        const next = rows[rows.indexOf(target) + (key === 'ArrowDown' ? 1 : -1)];
        if (!next) return;
        const previousScrollTop = currentTarget.scrollTop;
        next.focus();
        if (currentTarget.scrollTop !== previousScrollTop) keyboardScrollTop.current = currentTarget.scrollTop;
      }
    },
    onScroll(event: UIEvent<HTMLDivElement>) {
      const movedByKeyboard = event.currentTarget.scrollTop === keyboardScrollTop.current;
      keyboardScrollTop.current = null;
      if (!movedByKeyboard) onScroll();
    },
  };
}

export function PresetListFolderContents({ children }: { children: ReactNode }) {
  const present = useIsPresent();
  return (
    <motion.div
      inert={!present}
      animate={{ height: 'auto', opacity: 1 }}
      className="ml-4 pl-2 border-l-[1.5px] border-border-color/50 space-y-1 overflow-hidden pt-1"
      exit={{ height: 0, opacity: 0 }}
      initial={{ height: 0, opacity: 0 }}
    >
      {children}
    </motion.div>
  );
}
