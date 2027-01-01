import { describe, expect, it } from 'vitest';
import { computeSortedLibrary } from './useSortedLibrary';
import { FlagStatus, ImageFlag, RawStatus, type ImageFile } from '../types/library';

const ratings: Record<string, number> = { '/a.raw': 0, '/b.raw': 2, '/c.raw': 3, '/d.raw': 4, '/e.raw': 5 };
const makeImage = (path: string, modified: number, flag: ImageFile['flag'] = null): ImageFile => ({
  exif: null,
  flag,
  group_id: null,
  is_cloud_placeholder: false,
  is_edited: false,
  is_raw: true,
  is_virtual_copy: false,
  is_video: false,
  modified,
  path,
  rating: 0,
  tags: [],
});

const imageList = Object.keys(ratings).map((path, i) => makeImage(path, i));

const filtered = (rating: number, ratingExact?: boolean, ratingOperator?: 'gte' | 'eq' | 'lte') =>
  computeSortedLibrary(
    {
      imageList,
      imageRatings: ratings,
      filterCriteria: { colors: [], rating, ratingExact, ratingOperator, rawStatus: RawStatus.All },
      searchCriteria: { tags: [], text: '', mode: 'AND' },
      sortCriteria: { key: 'name', order: 'asc' },
    },
    { appSettings: {} },
  ).map((image) => image.path);

describe('rating filter', () => {
  it('supports upstream operators while respecting old exact preferences unless explicitly overridden', () => {
    expect(filtered(3, false, 'eq')).toEqual(['/c.raw']);
    expect(filtered(3, false, 'lte')).toEqual(['/a.raw', '/b.raw', '/c.raw']);
    expect(filtered(3, true, 'gte')).toEqual(['/c.raw', '/d.raw', '/e.raw']);
  });

  it('shows the rating and higher by default', () => {
    expect(filtered(3)).toEqual(['/c.raw', '/d.raw', '/e.raw']);
    expect(filtered(5)).toEqual(['/e.raw']);
  });

  it('shows only the exact rating when ratingExact is set', () => {
    expect(filtered(3, true)).toEqual(['/c.raw']);
    expect(filtered(2, true)).toEqual(['/b.raw']);
    expect(filtered(1, true)).toEqual([]);
  });

  it('keeps All and Unrated unchanged', () => {
    expect(filtered(0, true)).toHaveLength(5);
    expect(filtered(-1, true)).toEqual(['/a.raw']);
  });
});

describe('flag filter and rating sort', () => {
  const flagged: ImageFile[] = [
    makeImage('/pick.raw', 0, ImageFlag.Pick),
    makeImage('/none.raw', 1),
    makeImage('/reject.raw', 2, ImageFlag.Reject),
    makeImage('/old.raw', 3),
  ];
  const stars: Record<string, number> = { '/pick.raw': 2, '/none.raw': 1, '/reject.raw': 5, '/old.raw': 3 };

  const list = (flagStatus?: FlagStatus, sortCriteria = { key: 'name', order: 'asc' }) =>
    computeSortedLibrary(
      {
        imageList: flagged,
        imageRatings: stars,
        filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All, flagStatus },
        searchCriteria: { tags: [], text: '', mode: 'AND' },
        sortCriteria,
      },
      { appSettings: {} },
    ).map((image) => image.path);

  it('filters by flag; images from before flags existed count as unflagged', () => {
    expect(list()).toHaveLength(4);
    expect(list(FlagStatus.All)).toHaveLength(4);
    expect(list(FlagStatus.Picked)).toEqual(['/pick.raw']);
    expect(list(FlagStatus.Unflagged)).toEqual(['/none.raw', '/old.raw']);
    expect(list(FlagStatus.ExcludeRejected)).toEqual(['/none.raw', '/old.raw', '/pick.raw']);
    expect(list(FlagStatus.Rejected)).toEqual(['/reject.raw']);
  });

  it('sorts rejected images below unrated ones by rating, whatever their stars', () => {
    expect(list(FlagStatus.All, { key: 'rating', order: 'desc' })).toEqual([
      '/old.raw',
      '/pick.raw',
      '/none.raw',
      '/reject.raw',
    ]);
  });
});

describe('stacks under an Unrated filter', () => {
  const stacked = (path: string, position: number) => ({
    ...makeImage(path, position),
    stack: { id: 'bracket', position },
  });
  const bracket = [stacked('/x/dark.raw', 1), stacked('/x/normal.raw', 0), stacked('/x/light.raw', 2)];
  const unrated = (imageRatings: Record<string, number>) =>
    computeSortedLibrary(
      {
        imageList: bracket,
        imageRatings,
        filterCriteria: { colors: [], rating: -1, rawStatus: RawStatus.All },
        searchCriteria: { tags: [], text: '', mode: 'AND' },
        sortCriteria: { key: 'name', order: 'asc' },
        expandedStacks: new Set(),
      },
      { appSettings: {} },
    ).map((image) => image.path);

  it('shows the cover while unrated, and shows nothing (not a member) once the cover is rated', () => {
    expect(unrated({})).toEqual(['/x/normal.raw']);
    expect(unrated({ '/x/normal.raw': 3 })).toEqual([]);
  });
});

describe('capture-date ordering', () => {
  it('uses recorded UTC instants and ignores folder display shifts', () => {
    const photos: ImageFile[] = [
      {
        ...makeImage('/trip/hawaii.jpg', 1),
        exif: { DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' },
      },
      {
        ...makeImage('/trip/japan.jpg', 2),
        exif: { DateTimeOriginal: '2026:10:20 12:00:00', OffsetTimeOriginal: '+09:00' },
      },
    ];
    const appSettings = { grouping: 'off' as const, folderCaptureTimeShiftMinutes: { '/trip': 1140 } };
    const result = computeSortedLibrary(
      {
        imageList: photos,
        imageRatings: {},
        filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
        searchCriteria: { tags: [], text: '', mode: 'AND' },
        sortCriteria: { key: 'date_taken', order: 'asc' },
      },
      { appSettings },
    );
    expect(result.map((image) => image.path)).toEqual(['/trip/japan.jpg', '/trip/hawaii.jpg']);
  });
});

describe('Folder & Date Taken sort (#637)', () => {
  const taken = (path: string, when: string) => ({ ...makeImage(path, 0), exif: { DateTimeOriginal: when } });
  const photos = [
    taken('/lib/2024-10/B.ARW', '2024:10:02 09:00:00'),
    taken('/lib/2024-2/sub/D.ARW', '2024:02:09 08:00:00'),
    taken('/lib/2024-2/C.ARW', '2024:02:03 15:00:00'),
    taken('/lib/2024-2/A.ARW', '2024:02:03 09:00:00'),
    taken('/lib/2024-10/E.ARW', '2024:10:01 09:00:00'),
  ];
  const sorted = (order: string) =>
    computeSortedLibrary(
      {
        imageList: photos,
        imageRatings: {},
        filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
        searchCriteria: { tags: [], text: '', mode: 'AND' },
        sortCriteria: { key: 'folder_date', order },
      },
      { appSettings: {} },
    ).map((image) => image.path.replace('/lib/', ''));

  it('lists folders in tree order with numbers compared as numbers, then capture time inside each folder', () => {
    expect(sorted('asc')).toEqual([
      '2024-2/A.ARW',
      '2024-2/C.ARW',
      '2024-2/sub/D.ARW',
      '2024-10/E.ARW',
      '2024-10/B.ARW',
    ]);
  });

  it('keeps two folders whose names only differ in leading zeros apart', () => {
    const mixed = [
      taken('/lib/Trip 1/B.ARW', '2024:01:01 10:00:00'),
      taken('/lib/Trip 01/C.ARW', '2024:01:01 11:00:00'),
      taken('/lib/Trip 1/A.ARW', '2024:01:01 12:00:00'),
      taken('/lib/Trip 01/D.ARW', '2024:01:01 13:00:00'),
    ];
    const folders = computeSortedLibrary(
      {
        imageList: mixed,
        imageRatings: {},
        filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
        searchCriteria: { tags: [], text: '', mode: 'AND' },
        sortCriteria: { key: 'folder_date', order: 'asc' },
      },
      { appSettings: {} },
    ).map((image) => image.path.split('/')[2]);
    expect(folders[0]).toBe(folders[1]);
    expect(folders[2]).toBe(folders[3]);
  });

  it('reverses the whole order for descending', () => {
    expect(sorted('desc')).toEqual(sorted('asc').reverse());
  });
});

describe('AI similarity search', () => {
  const photos = ['/lib/beach.jpg', '/lib/dog.jpg', '/lib/street.jpg', '/lib/zebra.jpg'].map((path, i) =>
    makeImage(path, i),
  );
  const run = (scores: Record<string, number> | null, rating = 0, text = '') =>
    computeSortedLibrary(
      {
        imageList: photos,
        imageRatings: { '/lib/dog.jpg': 3 },
        filterCriteria: { colors: [], rating, rawStatus: RawStatus.All },
        searchCriteria: { tags: [], text, mode: 'AND' },
        sortCriteria: { key: 'name', order: 'desc' },
        similaritySearch: scores && {
          kind: 'text',
          query: 'dog on a beach',
          scores,
          indexed: 4,
          total: 4,
          weak: false,
        },
      },
      { appSettings: {} },
    ).map((image) => image.path);

  it('shows only ranked photos, best match first, whatever the sort setting', () => {
    expect(run({ '/lib/street.jpg': 0.21, '/lib/dog.jpg': 0.29, '/lib/beach.jpg': 0.27 })).toEqual([
      '/lib/dog.jpg',
      '/lib/beach.jpg',
      '/lib/street.jpg',
    ]);
  });

  it('still applies the library filters and the text search', () => {
    const scores = { '/lib/dog.jpg': 0.29, '/lib/beach.jpg': 0.27 };
    expect(run(scores, 3)).toEqual(['/lib/dog.jpg']);
    expect(run(scores, 0, 'beach')).toEqual(['/lib/beach.jpg']);
  });

  it('leaves the normal sort alone without a similarity search', () => {
    expect(run(null)).toEqual(['/lib/zebra.jpg', '/lib/street.jpg', '/lib/dog.jpg', '/lib/beach.jpg']);
  });
});

describe('effective capture dates and folder mismatch filter (#745)', () => {
  it('sorts by the photo date, and folder display shifts still do not change the order', () => {
    const early = {
      ...makeImage('/a/early.raw', 0),
      exif: { DateTimeOriginal: '2026:10:19 01:00:00' },
    };
    const late = {
      ...makeImage('/b/late.raw', 0),
      exif: { DateTimeOriginal: '2026:10:19 02:00:00' },
    };
    const sorted = (images: ImageFile[]) =>
      computeSortedLibrary(
        {
          imageList: images,
          imageRatings: {},
          filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
          searchCriteria: { tags: [], text: '', mode: 'AND' },
          sortCriteria: { key: 'date_taken', order: 'asc' },
        },
        { appSettings: { folderCaptureTimeShiftMinutes: { '/a': 120 } } },
      ).map((image) => image.path);
    expect(sorted([early, late])).toEqual(['/a/early.raw', '/b/late.raw']);
    expect(sorted([{ ...early, capture_time_override: '2026-10-19T03:30:00' }, late])).toEqual([
      '/b/late.raw',
      '/a/early.raw',
    ]);
    expect(sorted([{ ...early, capture_time_override: '2025-01-01T00:30:00' }, late])).toEqual([
      '/a/early.raw',
      '/b/late.raw',
    ]);
  });

  it('filters with the backend folder windows, the late-night grace and photo dates', () => {
    const photos = [
      {
        ...makeImage('/lib/2026-10-19/good.raw', 0),
        exif: { DateTimeOriginal: '2026:10:19 12:00:00' },
      },
      {
        ...makeImage('/lib/2026-10-19/bad.raw', 1),
        exif: { DateTimeOriginal: '2026:10:20 12:00:00' },
      },
      {
        ...makeImage('/lib/2026-10-19/late-night.raw', 3),
        exif: { DateTimeOriginal: '2026:10:20 03:59:59' },
      },
      {
        ...makeImage('/lib/Room 1205/any.raw', 4),
        exif: { DateTimeOriginal: '2026:10:20 12:00:00' },
      },
      {
        ...makeImage('/lib/2026-10-19/fixed.raw', 2),
        exif: { DateTimeOriginal: '2026:10:20 12:00:00' },
        capture_time_override: '2026-10-19T08:00:00',
      },
    ];
    expect(
      computeSortedLibrary(
        {
          imageList: photos,
          imageRatings: {},
          filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All, dateMismatch: true },
          searchCriteria: { tags: [], text: '', mode: 'AND' },
          sortCriteria: { key: 'name', order: 'asc' },
          folderDateWindows: {
            '/lib/2026-10-19': { start: '2026-10-19T00:00:00', end: '2026-10-20T04:00:00' },
            '/lib/Room 1205': null,
          },
        },
        { appSettings: {} },
      ).map((image) => image.path),
    ).toEqual(['/lib/2026-10-19/bad.raw']);
  });
});

it('works out each capture time once for a sort by date', () => {
  let reads = 0;
  const count = 300;
  const photos = Array.from({ length: count }, (_, i) => {
    const second = (i * 7) % count;
    const time = `2026:10:19 12:${String(Math.floor(second / 60)).padStart(2, '0')}:${String(second % 60).padStart(2, '0')}`;
    return {
      ...makeImage(`/${second}.raw`, 0),
      exif: {
        get DateTimeOriginal() {
          reads += 1;
          return time;
        },
      },
    };
  });
  const sorted = computeSortedLibrary(
    {
      imageList: photos,
      imageRatings: {},
      filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All },
      searchCriteria: { tags: [], text: '', mode: 'AND' },
      sortCriteria: { key: 'date_taken', order: 'asc' },
    },
    {},
  );
  expect(sorted.map(({ path }) => path)).toEqual(Array.from({ length: count }, (_, i) => `/${i}.raw`));
  expect(reads).toBeLessThan(count * 5);
});
