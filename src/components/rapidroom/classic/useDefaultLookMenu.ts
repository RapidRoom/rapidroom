import { useCallback, useContext } from 'react';
import type { MenuPlacement } from '../../../context/ContextMenuContext';
import { DefaultLookContext } from '../../../hooks/rapidroom/useClassicLook';
import type { Option } from '../../../types/ui';

interface MenuOpeners {
  showContextMenu: (x: number, y: number, options: Option[], defaultLook?: boolean) => void;
  showMenuAt: (rect: DOMRect, options: Option[], placement?: MenuPlacement, defaultLook?: boolean) => void;
}

/** Carry the caller's look to menus that render outside its theme scope. */
export function useDefaultLookMenu(value: unknown) {
  const defaultLook = useContext(DefaultLookContext);
  const menu = value as MenuOpeners;
  const { showContextMenu, showMenuAt } = menu;
  const showDefaultContextMenu = useCallback(
    (x: number, y: number, options: Option[]) => showContextMenu(x, y, options, true),
    [showContextMenu],
  );
  const showDefaultMenuAt = useCallback(
    (rect: DOMRect, options: Option[], placement?: MenuPlacement) => showMenuAt(rect, options, placement, true),
    [showMenuAt],
  );
  return defaultLook ? { ...menu, showContextMenu: showDefaultContextMenu, showMenuAt: showDefaultMenuAt } : menu;
}
