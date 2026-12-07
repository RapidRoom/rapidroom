import { reconcileWorkspace, type NormalizedWorkspace } from '../store/useUIStore';
import type { WorkspaceState } from '../types/settings';
import { createLightroomWorkspace } from './lightroomWorkspace';

/**
 * The workspace to show when switching presets. Optional panels (Tethering,
 * Terminal) are filtered by what this installation actually supports, so a
 * supported Tethering tab survives the round trip through the Lightroom layout.
 */
export function workspaceForPreset(
  preset: 'rapidroom' | 'lightroom',
  current: WorkspaceState,
  backup: WorkspaceState | undefined,
  support: { tethering: boolean; terminal: boolean },
): NormalizedWorkspace {
  return reconcileWorkspace(
    preset === 'lightroom' ? createLightroomWorkspace(current) : (backup ?? current),
    support.tethering,
    'photo',
    support.terminal,
  );
}
