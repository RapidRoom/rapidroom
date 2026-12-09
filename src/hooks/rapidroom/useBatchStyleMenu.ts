import { useEffect } from 'react';
import type { TFunction } from 'i18next';
import { WandSparkles } from 'lucide-react';
import { toast } from 'react-toastify';
import { chooseBatchStyle, runBatchStyle } from '../../components/rapidroom/presets/BatchStyleDialog';
import { useLibraryStore } from '../../store/useLibraryStore';
import { loadPresetCatalog, usePresetCatalog } from '../../store/usePresetCatalog';
import type { Preset } from '../../types/editor';
import type { Option } from '../../types/ui';
import { resolveRecentPresets, useRecentPresetsStore } from '../../utils/rapidroom/recentPresets';

const isStyle = (preset: Preset) => preset.presetType !== 'tool' && !preset.unavailableReason;

export function useBatchStyleCatalog() {
  useEffect(() => {
    void loadPresetCatalog().catch((error) => console.error('Failed to load presets:', error));
  }, []);
}

export function buildBatchStyleMenu(t: TFunction, selection: string[]): Option[] {
  const photos = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const paths = selection.filter((path) => {
    const image = photos.get(path);
    return image && !image.is_video && !image.is_video_project;
  });
  if (!paths.length) return [];

  const catalog = usePresetCatalog.getState();
  const groups = catalog.loadError ? [] : catalog.presets;
  const styles = groups
    .flatMap(({ folder, preset }) => (folder ? folder.children : preset ? [preset] : []))
    .filter(isStyle);
  const recent = resolveRecentPresets(useRecentPresetsStore.getState().recentPresetIds, groups).filter(isStyle);
  const favorites = styles.filter((preset) => preset.favorite);
  const options = (presets: Preset[]) =>
    presets.map((preset) => ({ label: preset.name, onClick: () => void runBatchStyle(paths, preset) }));

  return [
    {
      label: t('batchStyles.apply'),
      icon: WandSparkles,
      submenu: [
        recent.length
          ? { label: t('editor.presets.recentFolder'), submenu: options(recent) }
          : { label: t('editor.presets.recentFolder'), disabled: true },
        favorites.length
          ? { label: t('editor.presets.favorites'), submenu: options(favorites) }
          : { label: t('editor.presets.favorites'), disabled: true },
        {
          label: t('batchStyles.all'),
          onClick: () => {
            void loadPresetCatalog()
              .then(() => {
                const { presets } = usePresetCatalog.getState();
                chooseBatchStyle(
                  paths,
                  presets
                    .flatMap(({ folder, preset }) => (folder ? folder.children : preset ? [preset] : []))
                    .filter(isStyle),
                );
              })
              .catch((error) => toast.error(t('settings.presetsLoadFailed', { error: String(error) })));
          },
        },
      ],
    },
  ];
}
