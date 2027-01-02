// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import type { ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { Panel } from '../../types/ui';
import { useSortedLibrary } from '../useSortedLibrary';
import { useDropHiddenSelection } from './useDropHiddenSelection';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = {
  editor: useEditorStore.getState(),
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
    imageList: ['/a.raw', '/b.raw', '/c.raw'].map(
      (path) => ({ path, tags: [], is_edited: false }) as unknown as ImageFile,
    ),
    imageRatings: { '/a.raw': 3, '/b.raw': 4, '/c.raw': 0 },
  });
  root = createRoot(document.createElement('div'));
  await show();
});

afterEach(async () => {
  await act(async () => root.unmount());
  useEditorStore.setState(initial.editor, true);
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

const pairs = (...names: string[]) =>
  names.flatMap((name) =>
    ['raw', 'jpg'].map(
      (type) =>
        ({ path: `/${name}.${type}`, is_raw: type === 'raw', group_id: name, tags: [] }) as unknown as ImageFile,
    ),
  );
const openPhoto = (path: string) =>
  act(async () => useEditorStore.setState({ selectedImage: { path, isReady: true } as SelectedImage }));
const edit = (...paths: string[]) =>
  act(async () =>
    useLibraryStore.setState(({ imageList }) => ({
      imageList: imageList.map((image) => (paths.includes(image.path) ? { ...image, is_edited: true } : image)),
    })),
  );
const filterBy = (tag: string) => act(async () => useLibraryStore.getState().setSearchCriteria({ tags: [tag] }));

it('keeps each selected pair when its other half is shown instead', async () => {
  await act(async () => {
    useSettingsStore.setState({ appSettings: { grouping: 'raw' } as AppSettings });
    useLibraryStore.setState({ imageList: pairs('a', 'b', 'c') });
  });
  await select(['/a.raw', '/b.raw']);
  await act(async () => useSettingsStore.setState({ appSettings: { grouping: 'jpeg' } as AppSettings }));
  expect(selection()).toEqual([['/a.jpg', '/b.jpg'], '/b.jpg']);
});

it('goes to the JPEG when a filter hides the RAW of the only selected pair', async () => {
  await act(async () => {
    useSettingsStore.setState({ appSettings: { grouping: 'raw' } as AppSettings });
    useLibraryStore.setState({ imageList: pairs('a', 'b') });
  });
  await select(['/a.raw']);
  await filterBy('-type:raw');
  expect(selection()).toEqual([['/a.jpg'], '/a.jpg']);
});

it('goes to the cover when the selected photos end in a closed stack', async () => {
  await select(['/b.raw', '/c.raw']);
  await act(async () =>
    useLibraryStore.setState(({ imageList }) => ({
      imageList: imageList.map((image, position) => ({ ...image, stack: { id: 'burst', position } })),
    })),
  );
  expect(selection()).toEqual([['/a.raw'], '/a.raw']);
});

it('takes photos that a filter in the Editor hides out of the selection, but not the open one', async () => {
  await select(['/a.raw', '/b.raw', '/c.raw']);
  await openPhoto('/c.raw');
  await act(async () => useUIStore.setState({ activeView: 'editor' }));
  await filterStars(4);
  expect(selection()[0]).toEqual(['/b.raw', '/c.raw']);
  expect(useEditorStore.getState().selectedImage?.path).toBe('/c.raw');
  await act(async () => useUIStore.setState({ activeView: 'library' }));
  expect(selection()).toEqual([['/b.raw'], '/b.raw']);
});

it.each(['library', 'editor'] as const)(
  'keeps the photo in work when an edit hides it in the %s',
  async (activeView) => {
    await act(async () => {
      useUIStore.setState({ activeView });
      useUIStore.getState().setActivePanel('rightTop', Panel.Adjustments);
    });
    await filterBy('edited:no');
    await select(['/a.raw', '/b.raw']);
    await openPhoto('/b.raw');
    await edit('/a.raw', '/b.raw');
    expect(selection()).toEqual([['/b.raw'], '/b.raw']);
    expect(useEditorStore.getState().selectedImage?.path).toBe('/b.raw');
  },
);

it('keeps all photos that Auto Sync edits until the filter changes', async () => {
  await act(async () => {
    useUIStore.setState({ activeView: 'editor' });
    useSettingsStore.setState({
      appSettings: { grouping: 'off', copyPasteSettings: { autoSync: true } } as unknown as AppSettings,
    });
  });
  await filterBy('edited:no');
  await select(['/a.raw', '/b.raw']);
  await openPhoto('/b.raw');
  await edit('/a.raw', '/b.raw');
  expect(selection()[0]).toEqual(['/a.raw', '/b.raw']);
  await filterStars(4);
  expect(selection()[0]).toEqual(['/b.raw']);
});
