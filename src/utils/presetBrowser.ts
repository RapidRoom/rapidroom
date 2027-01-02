import type { Preset } from '../types/editor';
import type { UserPreset } from '../hooks/usePresets';
import { presetUnavailableReason } from './rapidroom/presetLeftOut';

export { presetUnavailableReason };

export function filterPresetLibrary(
  items: UserPreset[],
  query: string,
  compatibleOnly: boolean,
  camera?: Parameters<typeof presetUnavailableReason>[1],
): UserPreset[] {
  const needle = query.trim().toLocaleLowerCase();
  const matches = (preset: Preset, group = '') =>
    (!compatibleOnly || !presetUnavailableReason(preset, camera)) &&
    (!needle || `${group} ${preset.name} ${preset.description ?? ''}`.toLocaleLowerCase().includes(needle));
  return items.flatMap((item) => {
    if (item.preset) return matches(item.preset) ? [item] : [];
    if (!item.folder) return [];
    const children = item.folder.children.filter((preset: Preset) => matches(preset, item.folder!.name));
    return children.length ? [{ folder: { ...item.folder, children } }] : [];
  });
}
