import i18n from 'i18next';
import { toast } from 'react-toastify';
import { expect, it, vi } from 'vitest';
import { mockCommand } from '../test/tauriMock';
import type { AppSettings } from '../types/settings';
import { useSettingsStore } from './useSettingsStore';

it('reports settings that cannot be saved once, until a save works again', async () => {
  vi.spyOn(i18n, 't').mockImplementation(((key: string) => key) as typeof i18n.t);
  vi.spyOn(console, 'error').mockImplementation(() => {});
  const error = vi.spyOn(toast, 'error').mockReturnValue(1);
  let failure: string | null = 'missing field `rating`';
  mockCommand('save_settings', () => {
    if (failure) throw new Error(failure);
  });
  const save = () => useSettingsStore.getState().handleSettingsChange({} as AppSettings);

  await save();
  await save();
  expect(error).toHaveBeenCalledTimes(1);
  failure = null;
  await save();
  failure = 'No space left on device';
  await save();
  expect(error.mock.calls.map(([message]) => message)).toEqual([
    'library.settingsSaveFailed',
    'library.settingsSaveFailed',
  ]);

  // Settings that are not to be written have their own message.
  useSettingsStore.setState({ settingsWritable: false });
  failure = null;
  await save();
  failure = 'read-only';
  await save();
  expect(error).toHaveBeenCalledTimes(2);
});
