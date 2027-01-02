import { afterEach, describe, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { mockCommand, invoke, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { ImageFile, SmartAlbum } from '../types/library';
import type { AppSettings } from '../types/settings';
import { changeGroupingMode, getGroupingMode } from './groupingMode';
import { captureSmartAlbumRules } from './smartAlbums';
import { computeCurrentSortedLibrary } from '../hooks/useSortedLibrary';
import { editKeywords } from '../hooks/useLibraryActions';
import { paintKeyword, setPainter } from '../store/useOrganizeStore';
import { assignKeyword } from './libraryOps';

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

describe('keywords in a smart album with its own grouping', () => {
  const give = {
    'the keyword panel': () => editKeywords(['/a.jpg'], { add: [['sea']] }),
    'a drop on a keyword': () => assignKeyword(['/a.jpg'], ['sea']),
    'the keyword painter': () => {
      setPainter(['sea']);
      paintKeyword('/a.jpg');
    },
  };
  const cases = Object.keys(give) as (keyof typeof give)[];

  it.each(cases)('%s follows the album, not the general setting', async (way) => {
    const album = { type: 'smart', id: 'smart', name: 'Smart', rules: captureSmartAlbumRules('/photos') } as SmartAlbum;
    const reached: string[][] = [];
    mockCommand(Invokes.AddKeywordsForPaths, (args) => void reached.push((args!.paths as string[]).toSorted()));
    for (const [own, general, expected] of [
      ['off', 'jpeg', ['/a.jpg']],
      ['jpeg', 'off', ['/a.jpg', '/a.raw']],
    ] as const) {
      useLibraryStore.setState({
        albumTree: [album],
        activeAlbumId: album.id,
        smartAlbumGrouping: own,
        imageList: ['/a.raw', '/a.jpg'].map(
          (path) => ({ path, group_id: 'a', tags: [], keywords: [], from_ai: [] }) as unknown as ImageFile,
        ),
      });
      useSettingsStore.setState({ appSettings: { grouping: general } as AppSettings });
      reached.length = 0;
      await give[way]();
      await vi.waitFor(() => expect(reached).toEqual([expected]));
    }
    setPainter(null);
  });
});
