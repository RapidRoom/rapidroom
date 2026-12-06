import { create } from 'zustand';
import type { UserPreset } from '../../hooks/usePresets';
import type { Preset } from '../../types/editor';

export const RECENT_PRESETS_LIMIT = 8;
export const RECENT_PRESETS_STORAGE_KEY = 'rapidroom.recentPresetIds';
export const RECENT_PRESETS_FOLDER_ID = 'recent';

type ReadableStorage = Pick<Storage, 'getItem'>;
type WritableStorage = Pick<Storage, 'setItem'>;

function defaultStorage(): Storage | null {
  try {
    return typeof globalThis.localStorage !== 'undefined' ? globalThis.localStorage : null;
  } catch {
    return null;
  }
}

export function normalizeRecentPresetIds(raw: unknown, limit: number = RECENT_PRESETS_LIMIT): string[] {
  if (!Array.isArray(raw) || limit <= 0) return [];
  const seen = new Set<string>();
  const normalized: string[] = [];
  for (const item of raw) {
    if (typeof item !== 'string' || item.trim() === '' || seen.has(item)) continue;
    seen.add(item);
    normalized.push(item);
    if (normalized.length >= limit) break;
  }
  return normalized;
}

export function addRecentPresetId(
  ids: readonly string[],
  presetId: string,
  limit: number = RECENT_PRESETS_LIMIT,
): string[] {
  if (typeof presetId !== 'string' || presetId.trim() === '' || limit <= 0) {
    return normalizeRecentPresetIds(ids, limit);
  }
  return normalizeRecentPresetIds([presetId, ...ids], limit);
}

export function resolveRecentPresets(
  recentIds: readonly string[],
  items: readonly UserPreset[],
  excludingId?: string | null,
): Preset[] {
  if (recentIds.length === 0 || items.length === 0) return [];
  const byId = new Map<string, Preset>();
  for (const item of items) {
    if (item.preset) {
      byId.set(item.preset.id, item.preset);
    } else if (item.folder?.children) {
      for (const child of item.folder.children) {
        byId.set(child.id, child);
      }
    }
  }
  const resolved: Preset[] = [];
  for (const id of recentIds) {
    if (excludingId && id === excludingId) continue;
    const preset = byId.get(id);
    if (preset) resolved.push(preset);
  }
  return resolved;
}

export function readRecentPresetIds(storage: ReadableStorage | null = defaultStorage()): string[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(RECENT_PRESETS_STORAGE_KEY);
    if (!raw) return [];
    return normalizeRecentPresetIds(JSON.parse(raw));
  } catch {
    return [];
  }
}

export function writeRecentPresetIds(ids: readonly string[], storage: WritableStorage | null = defaultStorage()): void {
  if (!storage) return;
  try {
    storage.setItem(RECENT_PRESETS_STORAGE_KEY, JSON.stringify(normalizeRecentPresetIds(ids)));
  } catch {
    // Ignore quota or storage-access failures; in-memory state stays usable.
  }
}

interface RecentPresetsState {
  recentPresetIds: string[];
  recordRecentPreset: (presetId: string) => void;
  clearRecentPresets: () => void;
  reloadRecentPresets: (storage?: ReadableStorage | null) => void;
}

export const useRecentPresetsStore = create<RecentPresetsState>((set) => ({
  recentPresetIds: readRecentPresetIds(),
  recordRecentPreset: (presetId) =>
    set((state) => {
      const next = addRecentPresetId(state.recentPresetIds, presetId);
      if (
        next.length === state.recentPresetIds.length &&
        next.every((id, index) => id === state.recentPresetIds[index])
      ) {
        return state;
      }
      writeRecentPresetIds(next);
      return { recentPresetIds: next };
    }),
  clearRecentPresets: () => {
    writeRecentPresetIds([]);
    set({ recentPresetIds: [] });
  },
  reloadRecentPresets: (storage) => set({ recentPresetIds: readRecentPresetIds(storage) }),
}));

export function recordRecentPreset(presetId: string): void {
  useRecentPresetsStore.getState().recordRecentPreset(presetId);
}
