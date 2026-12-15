import { useEffect, useRef } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { selectActiveSmartAlbum, useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { persistedFilterCriteria, rapidRoomFilterCriteria } from '../../utils/rapidroom/legacyFilters';

const PERSISTED_PILL = /^-?(rating|type|edited|flag|label|color)\s*[:<>=]|^kw:none$/i;

export function useLibraryFilterPersistence() {
  const { appSettings, handleSettingsChange } = useSettingsStore(
    useShallow((state) => ({
      appSettings: state.appSettings,
      handleSettingsChange: state.handleSettingsChange,
    })),
  );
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
    library.setSearchCriteria({ tags: appSettings.libraryFilter ?? [] });
  }, [appSettings, leavingSmartAlbum, smartAlbumActive]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings || smartAlbumActive || leavingSmartAlbum) return;
    const persisted = persistedFilterCriteria(filterCriteria);
    if (JSON.stringify(appSettings.filterCriteria ?? {}) !== JSON.stringify(persisted)) {
      handleSettingsChange({
        ...appSettings,
        filterCriteria: Object.keys(persisted).length > 0 ? persisted : undefined,
      });
    }
  }, [filterCriteria, appSettings, handleSettingsChange, smartAlbumActive, leavingSmartAlbum]);

  useEffect(() => {
    if (isInitialMount.current || !appSettings || smartAlbumActive || leavingSmartAlbum) return;
    const kept = filterPills.filter((pill) => PERSISTED_PILL.test(pill));
    if (JSON.stringify(appSettings.libraryFilter ?? []) !== JSON.stringify(kept)) {
      handleSettingsChange({ ...appSettings, libraryFilter: kept });
    }
  }, [filterPills, appSettings, handleSettingsChange, smartAlbumActive, leavingSmartAlbum]);

  useEffect(() => {
    if (appSettings) isInitialMount.current = false;
  }, [appSettings]);
}
