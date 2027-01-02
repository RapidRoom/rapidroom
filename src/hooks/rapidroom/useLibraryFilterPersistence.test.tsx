// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { showLibraryPhotos, useNavigatorStore } from '../../store/useNavigatorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { RawStatus, type SmartAlbum } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { applySmartAlbumRules } from '../../utils/smartAlbums';
import { useLibraryFilterPersistence } from './useLibraryFilterPersistence';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibrary = useLibraryStore.getState();
const initialSettings = useSettingsStore.getState();
let root: Root | null = null;

function Harness() {
  useLibraryFilterPersistence();
  return null;
}

afterEach(async () => {
  if (root) await act(async () => root!.unmount());
  root = null;
  useLibraryStore.setState(initialLibrary, true);
  useSettingsStore.setState(initialSettings, true);
});

it('does not persist v1 album filters and restores global filters on exit', async () => {
  const save = vi.fn();
  useSettingsStore.setState({
    appSettings: {
      libraryFilter: ['rating>=2'],
      filterCriteria: { denoiseStatus: 'marked' },
    } as AppSettings,
    handleSettingsChange: save,
  });
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(<Harness />));
  save.mockClear();
  const album: SmartAlbum = {
    type: 'smart',
    id: 'v1',
    name: 'Album filters',
    rules: {
      version: 1,
      scope: { type: 'folder', path: '/photos', recursive: true },
      filter: { colors: [], rating: 5, rawStatus: RawStatus.All, denoiseStatus: 'done' },
      search: { tags: ['kw:none'], text: '', mode: 'AND' },
      sort: { key: 'name', order: 'asc' },
      grouping: 'off',
    },
  };

  await act(async () => {
    applySmartAlbumRules(album.rules);
    useLibraryStore.setState({ albumTree: [album], activeAlbumId: album.id });
  });

  expect(useLibraryStore.getState().searchCriteria.tags).toEqual(['kw:none', 'rating>=5']);
  expect(save).not.toHaveBeenCalled();

  await act(async () => {
    useLibraryStore.setState({ activeAlbumId: null, currentFolderPath: '/photos' });
  });

  expect(useLibraryStore.getState().searchCriteria.tags).toEqual(['rating>=2']);
  expect(useLibraryStore.getState().filterCriteria).toMatchObject({ rating: 0, denoiseStatus: 'marked' });
  expect(save).not.toHaveBeenCalled();
});

it('a keyword clicked while such an album is open stays when the album is left', async () => {
  useSettingsStore.setState({
    appSettings: { libraryFilter: ['rating>=2'] } as AppSettings,
    handleSettingsChange: vi.fn(),
  });
  const album = { type: 'smart', id: 'v1', name: 'Saved', rules: {} } as unknown as SmartAlbum;
  const openView = () => useLibraryStore.setState({ activeAlbumId: null });
  useNavigatorStore.setState({ actions: { openView } as never });
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(<Harness />));
  await act(async () => useLibraryStore.setState({ albumTree: [album], activeAlbumId: album.id }));
  await act(async () => showLibraryPhotos('kw:Japan'));
  expect(useLibraryStore.getState().searchCriteria.tags).toEqual(['kw:Japan']);

  await act(async () => useLibraryStore.setState({ activeAlbumId: album.id }));
  await act(async () => useLibraryStore.getState().setSearchCriteria({ tags: ['rating:5'] }));
  await act(async () => openView());
  expect(useLibraryStore.getState().searchCriteria.tags).toEqual(['rating>=2']);
});
