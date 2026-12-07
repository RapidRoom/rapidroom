import { afterEach, describe, expect, it } from 'vitest';
import type { UserPreset } from '../../hooks/usePresets';
import type { Preset } from '../../types/editor';
import {
  RECENT_PRESETS_LIMIT,
  RECENT_PRESETS_STORAGE_KEY,
  addRecentPresetId,
  normalizeRecentPresetIds,
  readRecentPresetIds,
  recordRecentPreset,
  resolveRecentPresets,
  useRecentPresetsStore,
  writeRecentPresetIds,
} from './recentPresets';

function memoryStorage(initial: Record<string, string> = {}) {
  const data = new Map(Object.entries(initial));
  return {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => {
      data.set(key, value);
    },
  };
}

const preset = (id: string, name = id): Preset => ({
  id,
  name,
  adjustments: {},
});

afterEach(() => {
  useRecentPresetsStore.getState().clearRecentPresets();
});

describe('recent presets', () => {
  it('orders most recent first, deduplicates on reapply, and caps at 8', () => {
    let ids: string[] = [];
    for (let i = 1; i <= 10; i++) {
      ids = addRecentPresetId(ids, `p${i}`);
    }
    expect(ids).toHaveLength(RECENT_PRESETS_LIMIT);
    expect(ids).toEqual(['p10', 'p9', 'p8', 'p7', 'p6', 'p5', 'p4', 'p3']);

    // Reapplying an existing entry moves it to the front without duplicating or shrinking.
    ids = addRecentPresetId(ids, 'p5');
    expect(ids).toEqual(['p5', 'p10', 'p9', 'p8', 'p7', 'p6', 'p4', 'p3']);

    // Blank IDs are ignored.
    expect(addRecentPresetId(ids, '   ')).toEqual(ids);
  });

  it('resolves presets from root and folders in recency order and drops missing or deleting items', () => {
    const catalog: UserPreset[] = [
      { preset: preset('root-a', 'Root A') },
      {
        folder: {
          id: 'folder-1',
          name: 'Portraits',
          children: [preset('warm', 'Warm Renamed'), preset('cool', 'Cool')],
        },
      },
    ];

    const resolved = resolveRecentPresets(['deleted-id', 'warm', 'root-a', 'renamed-id-gone', 'cool'], catalog);
    expect(resolved.map((p) => [p.id, p.name])).toEqual([
      ['warm', 'Warm Renamed'],
      ['root-a', 'Root A'],
      ['cool', 'Cool'],
    ]);

    const whileDeleting = resolveRecentPresets(['warm', 'root-a'], catalog, 'warm');
    expect(whileDeleting.map((p) => p.id)).toEqual(['root-a']);
  });

  it('normalizes and round-trips through per-machine storage, tolerating corrupt values', () => {
    const storage = memoryStorage();
    writeRecentPresetIds(['a', 'b', 'a', '', 'c'], storage);
    expect(storage.getItem(RECENT_PRESETS_STORAGE_KEY)).toBe(JSON.stringify(['a', 'b', 'c']));
    expect(readRecentPresetIds(storage)).toEqual(['a', 'b', 'c']);

    expect(readRecentPresetIds(memoryStorage({ [RECENT_PRESETS_STORAGE_KEY]: '{not-json' }))).toEqual([]);
    expect(readRecentPresetIds(memoryStorage({ [RECENT_PRESETS_STORAGE_KEY]: '{"a":1}' }))).toEqual([]);
    expect(normalizeRecentPresetIds([123, null, 'valid', '  ', 'valid'])).toEqual(['valid']);
  });

  it('updates store state via recordRecentPreset and deduplicates repeated top entries', () => {
    recordRecentPreset('first');
    recordRecentPreset('second');
    recordRecentPreset('first');
    expect(useRecentPresetsStore.getState().recentPresetIds).toEqual(['first', 'second']);

    const before = useRecentPresetsStore.getState().recentPresetIds;
    recordRecentPreset('first');
    expect(useRecentPresetsStore.getState().recentPresetIds).toBe(before);
  });
});
