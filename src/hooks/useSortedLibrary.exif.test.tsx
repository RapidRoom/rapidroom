// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import type { ImageFile } from '../types/library';
import type { AppSettings } from '../types/settings';
import { mergeExifChunkIntoLibrary } from './useRapidRoomNavigation';
import { useSortedLibrary } from './useSortedLibrary';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('keeps the name-sorted library stable through background EXIF and unrelated settings updates', async () => {
  const library = useLibraryStore.getState();
  const settings = useSettingsStore.getState();
  const imageList = Array.from({ length: 2000 }, (_, i) => {
    const path = `/photo-${String(1999 - i).padStart(4, '0')}.raw`;
    return { path, is_raw: true } as ImageFile;
  });
  const root = createRoot(document.createElement('div'));
  const results = new Set<ImageFile[]>();
  let displayed: ImageFile[] = [];
  function Probe() {
    displayed = useSortedLibrary().displayList;
    results.add(displayed);
    return null;
  }

  try {
    useLibraryStore.setState({ imageList, exifByPath: {}, sortCriteria: { key: 'name', order: 'asc' } });
    useSettingsStore.setState({ appSettings: { grouping: 'off', theme: 'before' } as AppSettings });
    await act(async () => root.render(<Probe />));
    const expected = imageList.map(({ path }) => path).reverse();
    expect(displayed.map(({ path }) => path)).toEqual(expected);

    for (let i = 0; i < imageList.length; i += 250) {
      const chunk = Object.fromEntries(imageList.slice(i, i + 250).map(({ path }) => [path, { ISO: '100' }]));
      await act(async () => useLibraryStore.getState().setLibrary((state) => mergeExifChunkIntoLibrary(state, chunk)));
    }

    await act(async () => {
      const appSettings = useSettingsStore.getState().appSettings!;
      useSettingsStore.setState({ appSettings: { ...appSettings, theme: 'after' } });
    });

    expect(displayed.map(({ path }) => path)).toEqual(expected);
    expect(Object.keys(useLibraryStore.getState().exifByPath)).toHaveLength(2000);
    expect(results.size).toBe(1);
    expect(useLibraryStore.getState().imageList).toBe(imageList);
  } finally {
    await act(async () => root.unmount());
    useLibraryStore.setState(library);
    useSettingsStore.setState(settings);
  }
});
