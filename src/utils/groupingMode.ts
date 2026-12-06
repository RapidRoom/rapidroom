import { selectActiveSmartAlbum, selectSmartAlbumGrouping, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import type { GroupingMode } from '../types/settings';

export function getGroupingMode(fallback?: GroupingMode): GroupingMode {
  return (
    selectSmartAlbumGrouping(useLibraryStore.getState()) ??
    fallback ??
    useSettingsStore.getState().appSettings?.grouping ??
    'off'
  );
}

export function useGroupingMode(): GroupingMode {
  const smartAlbumGrouping = useLibraryStore(selectSmartAlbumGrouping);
  const globalGrouping = useSettingsStore((state) => state.appSettings?.grouping ?? 'off');
  return smartAlbumGrouping ?? globalGrouping;
}

export async function changeGroupingMode(grouping: GroupingMode): Promise<void> {
  const library = useLibraryStore.getState();
  if (selectActiveSmartAlbum(library)) {
    library.setLibrary({ smartAlbumGrouping: grouping });
    return;
  }

  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (appSettings) await handleSettingsChange({ ...appSettings, grouping });
}
