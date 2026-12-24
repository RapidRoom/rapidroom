import type { KeyboardEvent, ReactNode, SyntheticEvent } from 'react';
import clsx from 'clsx';
import { isAwaitingRecipe, refusesChange, useEditorStore } from '../../store/useEditorStore';

const holdBack = (event: SyntheticEvent) => {
  if (isAwaitingRecipe(useEditorStore.getState())) event.stopPropagation();
};
const refuse = (event: SyntheticEvent) => {
  if (!refusesChange()) return;
  event.preventDefault();
  event.stopPropagation();
};
// Keys on anything else stay with the shortcuts, such as the arrow to the next photo.
const refuseInField = (event: KeyboardEvent) => {
  if (event.target instanceof Element && event.target.matches('input, select, textarea')) refuse(event);
};

/**
 * An editing panel shows the previous photo's values until the photo's own have loaded. It takes no
 * changes until then, and fades when that takes longer than a moment. Only events are held back at
 * first, so a photo that loads at once shows no change of pointer, hover or focus.
 */
export default function PhotoPanelFrame({ children }: { children: ReactNode }) {
  const isWaiting = useEditorStore(isAwaitingRecipe);
  return (
    <div
      aria-busy={isWaiting}
      className={clsx('h-full transition-opacity duration-150', isWaiting && 'opacity-50 delay-200')}
      onPointerDownCapture={refuse}
      onMouseDownCapture={refuse}
      onTouchStartCapture={holdBack}
      onChangeCapture={holdBack}
      onClickCapture={holdBack}
      onDoubleClickCapture={holdBack}
      onContextMenuCapture={holdBack}
      onWheelCapture={holdBack}
      onKeyDownCapture={refuseInField}
    >
      {children}
    </div>
  );
}
