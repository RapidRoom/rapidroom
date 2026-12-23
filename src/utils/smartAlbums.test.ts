import { afterEach, describe, expect, it } from 'vitest';
import { computeSortedLibrary } from '../hooks/useSortedLibrary';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { RawStatus, SortDirection, type AlbumItem, type ImageFile, type SmartAlbum } from '../types/library';
import { LibraryViewMode, type AppSettings } from '../types/settings';
import { resetAlbumSyncState } from './albums';
import { useFolderDateStore } from './folderDates';
import {
  applySmartAlbumRules,
  captureSmartAlbumRules,
  parseSmartAlbumRules,
  saveCurrentFiltersAsSmartAlbum,
  updateSmartAlbumFromCurrentView,
} from './smartAlbums';

const initialLibrary = useLibraryStore.getState();
const initialSettings = useSettingsStore.getState();

afterEach(() => {
  useLibraryStore.setState(initialLibrary, true);
  useSettingsStore.setState(initialSettings, true);
  resetAlbumSyncState();
  resetTauriMock();
});

function mockAlbumPersistence(initialTree: AlbumItem[]) {
  let tree = structuredClone(initialTree);
  let revision = 0;
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: structuredClone(tree), revision }));
  mockCommand(Invokes.SaveAlbums, (args) => {
    if (args?.expectedRevision !== revision) throw new Error('ALBUMS_CONFLICT: stale revision');
    tree = structuredClone(args?.tree as AlbumItem[]);
    revision += 1;
    return { tree: structuredClone(tree), revision };
  });
  return () => tree;
}

function liveCriteria() {
  useLibraryStore.setState({
    filterCriteria: { colors: ['red'], rating: 3, ratingOperator: 'gte', rawStatus: RawStatus.All },
    searchCriteria: { tags: ['iso>=1600'], text: '', mode: 'AND' },
    sortCriteria: { key: 'iso', order: SortDirection.Descending },
  });
  useSettingsStore.setState({ appSettings: { grouping: 'raw' } as AppSettings });
}

const photo = (path: string, iso: number): ImageFile => ({
  exif: { PhotographicSensitivity: String(iso) },
  flag: null,
  group_id: null,
  is_cloud_placeholder: false,
  is_edited: false,
  is_raw: true,
  is_virtual_copy: false,
  is_video: false,
  modified: 0,
  path,
  rating: 0,
  tags: ['color:red'],
});

describe('smart album persistence', () => {
  it('saves the complete current view through the album compare-and-swap protocol', async () => {
    liveCriteria();
    const readTree = mockAlbumPersistence([{ type: 'album', id: 'manual', name: 'Manual', images: ['/photos/a.raw'] }]);

    const saved = await saveCurrentFiltersAsSmartAlbum('High ISO reds', '/photos/trip');

    expect(saved).toMatchObject({
      type: 'smart',
      name: 'High ISO reds',
      rules: {
        version: 1,
        scope: { type: 'folder', path: '/photos/trip', recursive: true },
        filter: { colors: ['red'], rating: 3 },
        search: { tags: ['iso>=1600'], mode: 'AND' },
        sort: { key: 'iso', order: 'desc' },
        grouping: 'raw',
      },
    });
    expect(readTree()).toHaveLength(2);
    expect(readTree()[1]).toEqual(saved);
    expect(parseSmartAlbumRules(JSON.parse(JSON.stringify(saved.rules)))).toEqual(saved.rules);
    expect(useLibraryStore.getState().albumTree).toEqual(readTree());
  });

  it('remembers a flat folder scope and defaults v1 rules without the field to recursive', () => {
    liveCriteria();
    useSettingsStore.setState({
      appSettings: { grouping: 'raw', libraryViewMode: LibraryViewMode.Flat } as AppSettings,
    });

    const flat = captureSmartAlbumRules('/photos/trip');
    expect(flat.scope.recursive).toBe(false);

    useSettingsStore.setState({
      appSettings: { grouping: 'raw', libraryViewMode: LibraryViewMode.Recursive } as AppSettings,
    });
    expect(captureSmartAlbumRules('/photos/trip').scope.recursive).toBe(true);

    const legacy = structuredClone(flat);
    delete legacy.scope.recursive;
    expect(parseSmartAlbumRules(legacy)?.scope.recursive).toBe(true);
  });

  it("keeps a smart album's saved folder scope when updating it from the current view", async () => {
    liveCriteria();
    useSettingsStore.setState({ appSettings: { libraryViewMode: LibraryViewMode.Flat } as AppSettings });
    const rules = (scope: Record<string, unknown>): SmartAlbum['rules'] => ({
      version: 1,
      scope: { type: 'folder', path: '/photos/trip', ...scope },
      filter: { colors: [], rating: 0, rawStatus: RawStatus.All },
      search: { tags: [], text: '', mode: 'AND' },
      sort: { key: 'name', order: 'asc' },
      grouping: 'off',
    });
    const readTree = mockAlbumPersistence([
      { type: 'smart', id: 'v1', name: 'Saved before the flag', rules: rules({}) },
      { type: 'smart', id: 'flat', name: 'Flat', rules: rules({ recursive: false }) },
    ]);

    await updateSmartAlbumFromCurrentView('v1');
    await updateSmartAlbumFromCurrentView('flat');

    const [v1, flat] = readTree() as SmartAlbum[];
    expect(v1.rules).toMatchObject({ scope: { recursive: true } });
    expect(flat.rules).toMatchObject({ scope: { recursive: false } });
  });

  it('updates a nested smart album without discarding unknown fields or changing its scope', async () => {
    liveCriteria();
    const smart: SmartAlbum = {
      type: 'smart',
      id: 'smart',
      name: 'Nested',
      rules: {
        ...captureSmartAlbumRules('/original/scope'),
        futureTopLevel: { keep: true },
        scope: { type: 'folder', path: '/original/scope', futureScope: 'keep' },
        filter: {
          colors: [],
          rating: 0,
          rawStatus: RawStatus.All,
          futureFilter: 'keep',
        },
      },
    };
    const readTree = mockAlbumPersistence([{ type: 'group', id: 'group', name: 'Group', children: [smart] }]);
    useLibraryStore.getState().setFilterCriteria({ rating: 5, colors: ['blue'] });

    await updateSmartAlbumFromCurrentView('smart');

    const group = readTree()[0];
    if (group.type !== 'group' || group.children[0].type !== 'smart') throw new Error('smart album was not preserved');
    expect(group.children[0].rules).toMatchObject({
      futureTopLevel: { keep: true },
      scope: { path: '/original/scope', futureScope: 'keep' },
      filter: { rating: 5, colors: ['blue'], futureFilter: 'keep' },
      grouping: 'raw',
    });
  });

  it('does not resurrect legacy no-keyword or rating rules when updating an album', async () => {
    const smart: SmartAlbum = {
      type: 'smart',
      id: 'legacy',
      name: 'Legacy',
      rules: {
        version: 1,
        scope: { type: 'folder', path: '/photos', recursive: true },
        filter: {
          colors: [],
          rating: 4,
          ratingOperator: 'eq',
          ratingExact: true,
          noKeywords: true,
          rawStatus: RawStatus.All,
        },
        search: { tags: [], text: '', mode: 'AND' },
        sort: { key: 'name', order: 'asc' },
        grouping: 'off',
      },
    };
    const readTree = mockAlbumPersistence([smart]);
    useLibraryStore.setState({
      filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
      searchCriteria: { tags: [], text: '', mode: 'AND' },
    });

    await updateSmartAlbumFromCurrentView('legacy');

    const updated = readTree()[0] as SmartAlbum;
    expect(updated.rules.filter.noKeywords).toBeUndefined();
    expect(updated.rules.filter.ratingOperator).toBeUndefined();
    expect(updated.rules.filter.ratingExact).toBeUndefined();
    applySmartAlbumRules(updated.rules);
    expect(useLibraryStore.getState().searchCriteria.tags).not.toContain('kw:none');
  });

  it('rejects unsupported versions instead of treating them as empty rules', () => {
    expect(parseSmartAlbumRules({ version: 2, scope: { type: 'folder', path: '/photos' } })).toBeNull();
    expect(parseSmartAlbumRules({ version: 1, scope: { type: 'folder', path: '' } })).toBeNull();
  });
});

describe('smart album evaluation', () => {
  it('matches the live filters after a JSON rule round-trip', () => {
    liveCriteria();
    const imageList = [photo('/low.raw', 400), photo('/high.raw', 1600), photo('/higher.raw', 3200)];
    const imageRatings = { '/low.raw': 5, '/high.raw': 3, '/higher.raw': 4 };
    const live = useLibraryStore.getState();
    const expected = computeSortedLibrary({ ...live, imageList, imageRatings }, useSettingsStore.getState()).map(
      (image) => image.path,
    );
    const rules = parseSmartAlbumRules(JSON.parse(JSON.stringify(captureSmartAlbumRules('/photos'))))!;

    const actual = computeSortedLibrary(
      {
        imageList,
        imageRatings,
        filterCriteria: rules.filter,
        searchCriteria: rules.search,
        sortCriteria: rules.sort,
      },
      { appSettings: { grouping: rules.grouping, groupEditedFiles: true } },
    ).map((image) => image.path);

    expect(actual).toEqual(expected);
    expect(actual).toEqual(['/higher.raw', '/high.raw']);
  });

  it('keeps the date-differs-from-folder filter through a rule round-trip (#745)', () => {
    useLibraryStore.setState({
      filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All, dateMismatch: true },
      searchCriteria: { tags: [], text: '', mode: 'AND' },
      sortCriteria: { key: 'name', order: SortDirection.Ascending },
    });
    useFolderDateStore.setState({
      windows: { '/photos/2026-01-01': { start: '2026-01-01T00:00:00', end: '2026-01-02T04:00:00' } },
    });
    const dated = (name: string, date: string): ImageFile => ({
      ...photo(`/photos/2026-01-01/${name}`, 100),
      exif: { DateTimeOriginal: date },
    });
    const imageList = [dated('a.raw', '2026:01:01 12:00:00'), dated('b.raw', '2026:01:05 12:00:00')];
    const rules = parseSmartAlbumRules(JSON.parse(JSON.stringify(captureSmartAlbumRules('/photos'))))!;
    expect(rules.filter.dateMismatch).toBe(true);
    const visible = computeSortedLibrary(
      {
        imageList,
        imageRatings: {},
        filterCriteria: rules.filter,
        searchCriteria: rules.search,
        sortCriteria: rules.sort,
      },
      { appSettings: { grouping: 'off' } },
    ).map((image) => image.path);
    expect(visible).toEqual(['/photos/2026-01-01/b.raw']);
    const junk = { ...JSON.parse(JSON.stringify(rules)), filter: { ...rules.filter, dateMismatch: 'yes' } };
    expect(parseSmartAlbumRules(junk)!.filter.dateMismatch).toBe(false);
  });
});
