// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { resetTauriMock } from '../../test/tauriMock';
import type { ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { useSortedLibrary } from '../useSortedLibrary';
import { useDropHiddenSelection } from './useDropHiddenSelection';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = {
  library: useLibraryStore.getState(),
  settings: useSettingsStore.getState(),
  ui: useUIStore.getState(),
};
let root: Root;

function Library({ isSettled = true }: { isSettled?: boolean }) {
  useDropHiddenSelection(useSortedLibrary().displayList, isSettled);
  return null;
}

const show = (isSettled?: boolean) => act(async () => root.render(<Library isSettled={isSettled} />));
const select = (paths: string[]) =>
  act(async () =>
    useLibraryStore.setState({ multiSelectedPaths: paths, libraryActivePath: paths[paths.length - 1] ?? null }),
  );
const filterStars = (rating: number) =>
  act(async () => useLibraryStore.getState().setFilterCriteria((criteria) => ({ ...criteria, rating })));
const selection = () => {
  const { multiSelectedPaths, libraryActivePath } = useLibraryStore.getState();
  return [multiSelectedPaths, libraryActivePath];
};

beforeEach(async () => {
  resetTauriMock();
  useUIStore.setState({ activeView: 'library' });
  useSettingsStore.setState({ appSettings: { grouping: 'off' } as AppSettings });
  useLibraryStore.setState({
    activeAlbumId: null,
    imageList: ['/a.raw', '/b.raw', '/c.raw'].map((path) => ({ path, tags: [] }) as unknown as ImageFile),
    imageRatings: { '/a.raw': 3, '/b.raw': 4, '/c.raw': 0 },
  });
  root = createRoot(document.createElement('div'));
  await show();
});

afterEach(async () => {
  await act(async () => root.unmount());
  useLibraryStore.setState(initial.library, true);
  useSettingsStore.setState(initial.settings, true);
  useUIStore.setState(initial.ui, true);
});

it('takes photos that a filter hides out of the selection', async () => {
  await select(['/a.raw', '/b.raw', '/c.raw']);
  await filterStars(3);
  expect(selection()).toEqual([['/a.raw', '/b.raw'], '/b.raw']);
});

it('leaves nothing selected when the filter leaves nothing', async () => {
  await select(['/a.raw', '/b.raw']);
  await filterStars(5);
  expect(selection()).toEqual([[], null]);
});

it('waits for a search or a folder that is still being read', async () => {
  await show(false);
  await select(['/a.raw', '/c.raw']);
  await filterStars(3);
  expect(selection()).toEqual([['/a.raw', '/c.raw'], '/c.raw']);
  await show(true);
  expect(selection()).toEqual([['/a.raw'], '/a.raw']);
});

it('keeps a new copy that the list does not have yet', async () => {
  await select(['/a.raw?vc=new']);
  expect(selection()).toEqual([['/a.raw?vc=new'], '/a.raw?vc=new']);
});

it('keeps the JPEG that was open in the editor while its pair is shown', async () => {
  await act(async () => {
    useSettingsStore.setState({ appSettings: { grouping: 'raw' } as AppSettings });
    useLibraryStore.setState({
      imageList: ['/a.raw', '/a.jpg'].map(
        (path) => ({ path, is_raw: path === '/a.raw', group_id: 'a', tags: [] }) as unknown as ImageFile,
      ),
    });
  });
  await select(['/a.jpg']);
  expect(selection()).toEqual([['/a.jpg'], '/a.jpg']);
});
