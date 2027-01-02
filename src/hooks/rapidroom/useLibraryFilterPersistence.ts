import { useEffect, useRef } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { selectActiveSmartAlbum, useLibraryStore } from '../../store/useLibraryStore';
import { isChosenFilter } from '../../store/useNavigatorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { persistedFilterCriteria, rapidRoomFilterCriteria } from '../../utils/rapidroom/legacyFilters';
import { patchSettings } from '../../utils/rapidroom/patchSettings';

const PERSISTED_PILL = /^-?(rating|type|edited|flag|label|color)\s*[:<>=]|^kw:none$/i;

export function useLibraryFilterPersistence() {
  const appSettings = useSettingsStore((state) => state.appSettings);
  const { filterCriteria, filterPills } = useLibraryStore(
    useShallow((state) => ({
      filterCriteria: state.filterCriteria,
      filterPills: state.searchCriteria.tags,
    })),
  );
  const smartAlbumActive = useLibraryStore((state) => selectActiveSmartAlbum(state) !== null);
  const isInitialMount = useRef(true);
  const wasSmartAlbumActive = useRef(false);
  const leavingSmartAlbum = wasSmartAlbumActive.current && !smartAlbumActive;

  useEffect(() => {
    wasSmartAlbumActive.current = smartAlbumActive;
    if (!leavingSmartAlbum || !appSettings) return;
    const library = useLibraryStore.getState();
    library.setFilterCriteria(rapidRoomFilterCriteria(appSettings.filterCriteria ?? {}));
    if (!isChosenFilter(library.searchCriteria.tags))
      library.setSearchCriteria({ tags: appSettings.libraryFilter ?? [] });
  }, [appSettings, leavingSmartAlbum, smartAlbumActive]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings || smartAlbumActive || leavingSmartAlbum) return;
    const persisted = persistedFilterCriteria(filterCriteria);
    if (JSON.stringify(appSettings.filterCriteria ?? {}) !== JSON.stringify(persisted)) {
      patchSettings({ filterCriteria: Object.keys(persisted).length > 0 ? persisted : undefined });
    }
  }, [filterCriteria, appSettings, smartAlbumActive, leavingSmartAlbum]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings || smartAlbumActive || leavingSmartAlbum) return;
    const kept = filterPills.filter((pill) => PERSISTED_PILL.test(pill));
    if (JSON.stringify(appSettings.libraryFilter ?? []) !== JSON.stringify(kept)) {
      patchSettings({ libraryFilter: kept });
    }
  }, [filterPills, appSettings, smartAlbumActive, leavingSmartAlbum]);

  useEffect(() => {
    if (appSettings) isInitialMount.current = false;
  }, [appSettings]);
}
