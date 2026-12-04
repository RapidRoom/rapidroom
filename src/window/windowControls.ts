export interface WindowControlState {
  canMinimize: boolean;
  canMaximize: boolean;
  /** True only on a native Wayland display. Elsewhere the ordinary controls stay. */
  nativeWayland: boolean;
  maximized: boolean;
  fullscreen: boolean;
}

export function visibleControls(state: WindowControlState | null, preference: string) {
  if (preference === 'hide') return { minimize: false, maximize: false };
  if (preference === 'always') return { minimize: true, maximize: true };
  // Unknown state, X11, macOS and Windows keep the existing controls; only the
  // native Wayland capability policy may hide one.
  if (!state?.nativeWayland) return { minimize: true, maximize: true };
  return { minimize: state.canMinimize, maximize: state.canMaximize };
}
