import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { platform } from '@tauri-apps/plugin-os';
import { AppSettings } from '../types/settings';
import { SupportedTypes } from '../types/library';
import { Invokes } from '../types/invokes';
import { DEFAULT_THEME_ID } from '../utils/themes';
import { setLightroomKeymapEnabled } from '../utils/keyboardUtils';
import { noteSettingsSaved, reportSettingsSaveError } from '../utils/rapidroom/settingsSaveError';

interface SettingsState {
  appSettings: AppSettings | null;
  persistedAiProvider: string | null;
  theme: string;
  supportedTypes: SupportedTypes | null;
  osPlatform: string;
  settingsWritable: boolean;

  // Actions
  initPlatform: () => void;
  setAppSettings: (settings: AppSettings | null) => void;
  setTheme: (theme: string) => void;
  setSupportedTypes: (types: SupportedTypes | null) => void;
  handleSettingsChange: (newSettings: AppSettings) => Promise<void>;
}

export const useSettingsStore = create<SettingsState>((set, get) => ({
  appSettings: null,
  persistedAiProvider: null,
  theme: DEFAULT_THEME_ID,
  supportedTypes: null,
  osPlatform: '',
  settingsWritable: true,

  initPlatform: () => {
    try {
      set({ osPlatform: platform() });
    } catch (_err) {
      set({ osPlatform: '' });
    }
  },

  setAppSettings: (settings) => set({ appSettings: settings, persistedAiProvider: settings?.aiProvider ?? 'cpu' }),

  setTheme: (theme) => set({ theme }),

  setSupportedTypes: (types) => set({ supportedTypes: types }),

  handleSettingsChange: async (newSettings: AppSettings) => {
    if (!newSettings) {
      console.error('handleSettingsChange was called with null settings. Aborting save operation.');
      return;
    }

    if (newSettings.theme && newSettings.theme !== get().theme) {
      set({ theme: newSettings.theme });
    }

    const { searchCriteria: _searchCriteria, ...settingsToSave } = newSettings as any;
    set({ appSettings: newSettings });
    if (!get().settingsWritable) return;

    try {
      await invoke(Invokes.SaveSettings, { settings: settingsToSave });
      set({ persistedAiProvider: newSettings.aiProvider ?? 'cpu' });
      noteSettingsSaved();
    } catch (err) {
      console.error('Failed to save settings:', err);
      reportSettingsSaveError(err);
    }
  },
}));

useSettingsStore.subscribe((state) => setLightroomKeymapEnabled(!!state.appSettings?.lightroomKeymap));
export const DEFAULT_OPEN_SECTIONS = ['current'];

export const toggleOpenSection = (section: string) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  const openSections = appSettings.openTreeSections ?? DEFAULT_OPEN_SECTIONS;
  void handleSettingsChange({
    ...appSettings,
    openTreeSections: openSections.includes(section)
      ? openSections.filter((open) => open !== section)
      : [...openSections, section],
  });
};
