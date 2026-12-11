import { useEffect } from 'react';
import { loadPresetCatalog, usePresetCatalog } from '../../store/usePresetCatalog';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { videoKind } from '../../store/videoIntegration';
import { presetUnavailableReason } from '../../utils/presetBrowser';
import { favoritePresetKeybinds, favoritePresets } from '../../utils/rapidroom/presetShortcuts';
import { applyRapidRoomPhotoPreset } from '../useRapidRoomPresets';

export function useFavoritePresetCatalog() {
  const ready = useEditorStore((state) => !!state.selectedImage?.isReady);
  const view = useUIStore((state) => state.activeView);
  useEffect(() => {
    if (ready && view === 'editor' && videoKind() === 'none') {
      void loadPresetCatalog().catch((error) => console.error('Failed to load favorite presets:', error));
    }
  }, [ready, view]);
}

function favoriteForOpenPhoto(index: number) {
  const { selectedImage } = useEditorStore.getState();
  if (useUIStore.getState().activeView !== 'editor' || !selectedImage?.isReady || videoKind() !== 'none') return;
  const { presets, loaded, loadError } = usePresetCatalog.getState();
  if (!loaded || loadError) return;
  const preset = favoritePresets(presets)[index];
  if (preset && !presetUnavailableReason(preset, selectedImage.exif?.Model)) return preset;
}

export function favoritePresetShortcutActions(setAdjustments: Parameters<typeof applyRapidRoomPhotoPreset>[1]) {
  return Object.fromEntries(
    favoritePresetKeybinds.map(({ action }, index) => [
      action,
      {
        shouldFire: () => !!favoriteForOpenPhoto(index),
        execute: () => {
          const preset = favoriteForOpenPhoto(index);
          if (preset) applyRapidRoomPhotoPreset(preset, setAdjustments);
        },
      },
    ]),
  );
}
