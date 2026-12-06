import { afterEach, describe, expect, it } from 'vitest';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { mockCommand, invoke, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { ImageFile, SmartAlbum } from '../types/library';
import type { AppSettings } from '../types/settings';
import { changeGroupingMode, getGroupingMode } from './groupingMode';
import { captureSmartAlbumRules } from './smartAlbums';
import { computeCurrentSortedLibrary } from '../hooks/useSortedLibrary';

const initialLibrary = useLibraryStore.getState();
const initialSettings = useSettingsStore.getState();

afterEach(() => {
  useLibraryStore.setState(initialLibrary, true);
  useSettingsStore.setState(initialSettings, true);
  resetTauriMock();
});

describe('view-scoped grouping', () => {
  it('changes a smart album grouping without writing the global setting', async () => {
    const album: SmartAlbum = {
      type: 'smart',
      id: 'smart',
      name: 'Smart',
      rules: { ...captureSmartAlbumRules('/photos'), grouping: 'raw' },
    };
    useLibraryStore.setState({ albumTree: [album], activeAlbumId: album.id, smartAlbumGrouping: 'raw' });
    useSettingsStore.setState({ appSettings: { grouping: 'off' } as AppSettings });
    mockCommand(Invokes.SaveSettings, () => {});

    expect(getGroupingMode()).toBe('raw');
    await changeGroupingMode('jpeg');

    expect(getGroupingMode()).toBe('jpeg');
    expect(captureSmartAlbumRules('/photos').grouping).toBe('jpeg');
    useLibraryStore.setState({
      imageList: [
        { path: '/a.raw', is_raw: true, group_id: 'pair' },
        { path: '/a.jpg', is_raw: false, group_id: 'pair' },
      ] as ImageFile[],
    });
    expect(computeCurrentSortedLibrary().map((image) => image.path)).toEqual(['/a.jpg']);
    expect(useLibraryStore.getState().smartAlbumGrouping).toBe('jpeg');
    expect(useSettingsStore.getState().appSettings?.grouping).toBe('off');
    expect(invoke).not.toHaveBeenCalledWith(Invokes.SaveSettings, expect.anything());
  });

  it('keeps the existing global behavior outside smart albums', async () => {
    useLibraryStore.setState({ activeAlbumId: null, smartAlbumGrouping: 'raw' });
    useSettingsStore.setState({ appSettings: { grouping: 'off' } as AppSettings });
    mockCommand(Invokes.SaveSettings, () => {});

    expect(getGroupingMode()).toBe('off');
    await changeGroupingMode('raw');

    expect(useSettingsStore.getState().appSettings?.grouping).toBe('raw');
    expect(invoke).toHaveBeenCalledWith(Invokes.SaveSettings, {
      settings: { grouping: 'raw' },
    });
  });
});
