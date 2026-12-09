import { reconcileWorkspace, type NormalizedWorkspace } from '../store/useUIStore';
import type { WorkspaceState } from '../types/settings';
import { createLightroomWorkspace } from './lightroomWorkspace';
import { isClassicPreset, type WorkspacePreset } from './rapidroom/classicPreset';

/**
 * The workspace to show when switching presets. Optional panels (Tethering,
 * Terminal) are filtered by what this installation actually supports, so a
 * supported Tethering tab survives the round trip through the Classic layout.
 */
export function workspaceForPreset(
  preset: WorkspacePreset | 'lightroom',
  current: WorkspaceState,
  backup: WorkspaceState | undefined,
  support: { tethering: boolean; terminal: boolean },
): NormalizedWorkspace {
  return reconcileWorkspace(
    isClassicPreset(preset) ? createLightroomWorkspace(current) : (backup ?? current),
    support.tethering,
    'photo',
    support.terminal,
  );
}
