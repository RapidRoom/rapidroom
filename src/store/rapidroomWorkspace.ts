import { Panel, type PanelRegion, type SavedRegions, type SidebarRegion } from '../types/ui';
import type { WorkspaceState } from '../types/settings';
import { clampDockHeight, DEFAULT_DOCK_HEIGHT } from '../utils/dockHeight';
import type { SwitcherPlacement } from './useUIStore';

const DOCK_LOAD_VIEWPORT = 1000;

const SIDEBAR_REGIONS: SidebarRegion[] = ['leftTop', 'leftBottom', 'rightTop', 'rightBottom'];
export const PANEL_REGIONS: PanelRegion[] = [...SIDEBAR_REGIONS, 'bottom'];

export const DEFAULT_SWITCHER_PLACEMENT: Record<PanelRegion, SwitcherPlacement> = {
  leftTop: 'bottom',
  leftBottom: 'bottom',
  rightTop: 'right',
  rightBottom: 'right',
  bottom: 'top',
};

// Saved layouts may omit the bottom dock. Copy the fallback, then keep a saved region only when it is set.
export const completeRegions = <T>(
  saved: SavedRegions<T> | undefined,
  fallback: Record<PanelRegion, T>,
): Record<PanelRegion, T> => {
  const next: Record<PanelRegion, T> = { ...fallback };
  if (!saved) return next;
  for (const region of PANEL_REGIONS) {
    const value = saved[region];
    if (value !== undefined) next[region] = value;
  }
  return next;
};

// Bump when a default panel moves; saved layouts below it get that panel moved once in reconcileWorkspace.
export const WORKSPACE_LAYOUT_VERSION = 1;

export interface NormalizedWorkspace extends WorkspaceState {
  panelLayout: Record<PanelRegion, Panel[]>;
  activePanels: Record<PanelRegion, Panel | null>;
  panelSwitcherPlacement: Record<PanelRegion, SwitcherPlacement>;
  bottomDockHeight: number;
}

// v1 moved Presets to the left sidebar; dropping its saved spot lets it land in its default region.
// Only a Presets panel still in its old default region moves, so a deliberate placement elsewhere is kept.
export const panelsMovedByLayoutVersion = (savedWorkspace: WorkspaceState) => {
  const savedRightTop = savedWorkspace.panelLayout.rightTop;
  return new Set<Panel>(
    (savedWorkspace.layoutVersion ?? 0) < 1 && Array.isArray(savedRightTop) && savedRightTop.includes(Panel.Presets)
      ? [Panel.Presets]
      : [],
  );
};

// Clamp against a fixed reference viewport, not window.innerHeight, which can be unsettled at load; BottomDock applies the live bounds when it renders.
export const loadedBottomDockHeight = (savedWorkspace: WorkspaceState) =>
  clampDockHeight(savedWorkspace.bottomDockHeight ?? DEFAULT_DOCK_HEIGHT, DOCK_LOAD_VIEWPORT, DOCK_LOAD_VIEWPORT);

export const completeLayoutRegions = <
  L extends Pick<WorkspaceState, 'panelLayout' | 'activePanels' | 'panelSwitcherPlacement'>,
>(
  layout: L,
) => ({
  ...layout,
  panelLayout: completeRegions(layout.panelLayout, {
    leftTop: [],
    leftBottom: [],
    rightTop: [],
    rightBottom: [],
    bottom: [],
  }),
  activePanels: completeRegions(layout.activePanels, {
    leftTop: null,
    leftBottom: null,
    rightTop: null,
    rightBottom: null,
    bottom: null,
  }),
  panelSwitcherPlacement: completeRegions(layout.panelSwitcherPlacement, DEFAULT_SWITCHER_PLACEMENT),
});
