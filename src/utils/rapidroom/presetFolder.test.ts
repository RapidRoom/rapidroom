import { save } from '@tauri-apps/plugin-dialog';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { AppSettings } from '../../types/settings';
import { savePresetDialog } from './presetFolder';

vi.mock('@tauri-apps/plugin-dialog', () => ({ save: vi.fn(), open: vi.fn() }));

const initial = useSettingsStore.getState();
const offered = () => vi.mocked(save).mock.calls.map(([options]) => options?.defaultPath);

beforeEach(() => {
  vi.mocked(save).mockReset();
  useSettingsStore.setState({
    appSettings: {} as AppSettings,
    handleSettingsChange: async (appSettings) => useSettingsStore.setState({ appSettings }),
  });
});
afterEach(() => useSettingsStore.setState(initial, true));

it('opens in the folder the last preset was saved to', async () => {
  vi.mocked(save).mockResolvedValueOnce('/looks/film/warm.rrpreset').mockResolvedValueOnce(null);

  expect(await savePresetDialog('A/B: warm.rrpreset', {})).toBe('/looks/film/warm.rrpreset');
  expect(await savePresetDialog('cold.xmp', {})).toBeNull();
  await savePresetDialog('all_presets.rrpreset', {});

  expect(offered()).toEqual(['A_B_ warm.rrpreset', '/looks/film/cold.xmp', '/looks/film/all_presets.rrpreset']);
});
