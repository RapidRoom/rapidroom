import { afterEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import type { UserPreset } from '../hooks/usePresets';
import {
  flushCatalogWrites,
  loadPresetCatalog,
  saveCatalogPresets,
  setCatalogPresets,
  usePresetCatalog,
} from './usePresetCatalog';

const initialState = usePresetCatalog.getState();

afterEach(() => {
  saveCatalogPresets.cancel();
  usePresetCatalog.setState(initialState, true);
  vi.restoreAllMocks();
});

describe('preset catalog load failures', () => {
  it('does not replace the catalog or save an edit after a failed load', async () => {
    vi.useFakeTimers();
    mockCommand('load_presets', () => {
      throw new Error('incompatible preset schema');
    });
    mockCommand('save_presets', () => undefined);
    await expect(loadPresetCatalog(true)).rejects.toThrow('incompatible preset schema');

    const edited = [
      {
        type: 'preset',
        preset: { id: 'new', name: 'New', presetType: 'style', adjustments: {} },
      } as unknown as UserPreset,
    ];
    setCatalogPresets(edited);
    saveCatalogPresets(edited);
    await flushCatalogWrites();

    expect(usePresetCatalog.getState().presets).toEqual([]);
    expect(invoke.mock.calls.filter(([name]) => name === 'save_presets')).toEqual([]);
    vi.useRealTimers();
  });
});
