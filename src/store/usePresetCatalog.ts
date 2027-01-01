import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import debounce from 'lodash.debounce';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import type { UserPreset } from '../hooks/usePresets';

interface CatalogState {
  presets: UserPreset[];
  isLoading: boolean;
  loaded: boolean;
  loadError: string | null;
}

export const usePresetCatalog = create<CatalogState>(() => ({
  presets: [],
  isLoading: true,
  loaded: false,
  loadError: null,
}));
let loading: Promise<void> | undefined;
let saving: Promise<unknown> = Promise.resolve();

export function setCatalogPresets(update: UserPreset[] | ((current: UserPreset[]) => UserPreset[])): void {
  if (usePresetCatalog.getState().loadError) return;
  const presets = typeof update === 'function' ? update(usePresetCatalog.getState().presets) : update;
  usePresetCatalog.setState({ presets, loaded: true });
}

export const saveCatalogPresets = debounce((presets: UserPreset[]) => {
  if (usePresetCatalog.getState().loadError) return;
  saving = saving.catch(() => undefined).then(() => invoke('save_presets', { presets }));
  void saving.catch((error) => {
    console.error('Failed to save presets:', error);
    toast.error(i18n.t('settings.presetsSaveFailed', { error: String(error) }), { toastId: 'presets-save-failed' });
  });
}, 500);

export async function flushCatalogWrites(): Promise<void> {
  saveCatalogPresets.flush();
  await saving;
}

export function loadPresetCatalog(refresh = false): Promise<void> {
  if (loading) return loading;
  if (usePresetCatalog.getState().loaded && !refresh) return Promise.resolve();
  const snapshot = usePresetCatalog.getState().presets;
  usePresetCatalog.setState({ isLoading: true });
  loading = (async () => {
    const pending = saving;
    // A failed save is reported by its own caller; it must not block reading the disk.
    try {
      await flushCatalogWrites();
    } catch {
      // already logged by saveCatalogPresets
    }
    const presets = await invoke<UserPreset[]>('load_presets');
    // A slow disk read must never overwrite a rename/delete made in the panel.
    if (usePresetCatalog.getState().presets === snapshot) {
      usePresetCatalog.setState({ presets, loaded: true });
      // The disk now matches the catalog, so an earlier failed save is no longer outstanding.
      if (saving === pending) saving = Promise.resolve();
    }
    usePresetCatalog.setState({ loadError: null });
  })()
    .catch((error) => {
      usePresetCatalog.setState({ loadError: String(error) });
      throw error;
    })
    .finally(() => {
      usePresetCatalog.setState({ isLoading: false });
      loading = undefined;
    });
  return loading;
}

/** Reads the file again after the backend has changed it. A read under way can have missed the change. */
export async function reloadPresetCatalog(): Promise<void> {
  await loading?.catch(() => undefined);
  await loadPresetCatalog(true);
}
