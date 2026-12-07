import { Panel } from '../types/ui';
import type { WorkspaceState } from '../types/settings';

export function createLightroomWorkspace(current: WorkspaceState): WorkspaceState {
  const panels = new Set(Object.values(current.panelLayout).flat());
  const placed = new Set([
    Panel.FolderTree,
    Panel.Presets,
    Panel.Adjustments,
    Panel.Crop,
    Panel.Masks,
    Panel.Ai,
    Panel.Metadata,
    Panel.Export,
  ]);
  return {
    ...current,
    leftPanelWidth: 245,
    bottomPanelHeight: 128,
    rightPanelWidth: 330,
    leftTopHeight: 450,
    rightTopHeight: 450,
    panelLayout: {
      leftTop: [Panel.FolderTree, Panel.Presets],
      leftBottom: [],
      // Develop needs the whole sidebar height; secondary tools remain tabs, and any panel
      // that is not placed elsewhere here (such as History) stays reachable as one of them.
      rightTop: [
        Panel.Adjustments,
        Panel.Crop,
        Panel.Masks,
        Panel.Ai,
        Panel.Metadata,
        Panel.Export,
        ...[...panels].filter((panel) => !placed.has(panel) && panel !== Panel.Terminal && panel !== Panel.Filmstrip),
      ],
      rightBottom: [],
      bottom: current.panelLayout.bottom ?? [],
    },
    activePanels: {
      leftTop: Panel.FolderTree,
      leftBottom: null,
      rightTop: Panel.Adjustments,
      rightBottom: null,
      bottom: null,
    },
    panelSwitcherPlacement: {
      leftTop: 'bottom',
      leftBottom: 'bottom',
      rightTop: 'top',
      rightBottom: 'bottom',
      bottom: 'top',
    },
  };
}

export { lightroomDefaultCombo } from './keyboardUtils';
