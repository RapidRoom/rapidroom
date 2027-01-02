// @vitest-environment jsdom
// #1325: the library view takes photos that it does not show out of the selection.
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import MainLibrary, { type MainLibraryProps } from './MainLibrary';
import { useSortedLibrary } from '../../hooks/useSortedLibrary';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { ImageFile } from '../../types/library';
import { type AppSettings, LibraryDisplayMode, LibraryViewMode } from '../../types/settings';

const empty = vi.hoisted(() => () => ({ default: () => null }));
vi.mock('./SettingsPanel', empty);
vi.mock('./library/LibraryGrid', empty);
vi.mock('./library/CullingView', empty);
vi.mock('./library/PhotoGroupsView', empty);
vi.mock('./library/FilterPills', empty);
vi.mock('./library/SmartAlbumControls', empty);
vi.mock('./library/AiSearchBanner', empty);
vi.mock('./library/JobsMenu', () => ({ JobsMenu: () => null }));
vi.mock('./library/LibraryHeader', () => ({ SearchInput: () => null, ViewOptionsDropdown: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = {
  library: useLibraryStore.getState(),
  settings: useSettingsStore.getState(),
  ui: useUIStore.getState(),
};
const PATHS = ['/p/a.raw', '/p/b.raw', '/p/c.raw'];
let root: Root;

function Harness() {
  const { displayList, total } = useSortedLibrary();
  const appSettings = useSettingsStore((state) => state.appSettings);
  const { multiSelectedPaths, libraryActivePath, isViewLoading } = useLibraryStore();
  const props = {
    appSettings,
    rootPaths: ['/p'],
    currentFolderPath: '/p',
    imageList: displayList,
    unfilteredCount: total,
    imageRatings: {},
    importState: {},
    isLoading: isViewLoading,
    libraryViewMode: LibraryViewMode.Flat,
    multiSelectedPaths,
    activePath: libraryActivePath,
  } as unknown as MainLibraryProps;
  return <MainLibrary {...props} />;
}

beforeEach(() => {
  resetTauriMock();
  mockCommand('library_query', () => []);
  useUIStore.setState({ activeView: 'library' });
  useLibraryStore.setState({
    rootPaths: ['/p'],
    currentFolderPath: '/p',
    activeAlbumId: null,
    imageList: PATHS.map((path) => ({ path, tags: [] }) as unknown as ImageFile),
    imageRatings: { [PATHS[0]]: 3 },
    multiSelectedPaths: PATHS,
    libraryActivePath: PATHS[2],
  });
  root = createRoot(document.createElement('div'));
});

afterEach(async () => {
  await act(async () => root.unmount());
  useLibraryStore.setState(initial.library, true);
  useSettingsStore.setState(initial.settings, true);
  useUIStore.setState(initial.ui, true);
});

it.each([LibraryDisplayMode.Grid, LibraryDisplayMode.List, LibraryDisplayMode.Cull])(
  'a filter takes the photos it hides out of the selection in the %s view',
  async (libraryDisplayMode) => {
    const appSettings = { grouping: 'off', checkForUpdates: false, libraryDisplayMode } as AppSettings;
    useSettingsStore.setState({ appSettings });
    await act(async () => root.render(<Harness />));
    expect(useLibraryStore.getState().multiSelectedPaths).toEqual(PATHS);

    const filter = () => useLibraryStore.getState().setFilterCriteria({ rating: 3 });
    await act(async () => {
      useLibraryStore.setState({ isViewLoading: true });
      filter();
    });
    expect(useLibraryStore.getState().multiSelectedPaths).toEqual(PATHS);
    await act(async () => useLibraryStore.setState({ isViewLoading: false }));
    expect(useLibraryStore.getState()).toMatchObject({ multiSelectedPaths: [PATHS[0]], libraryActivePath: PATHS[0] });
  },
);
