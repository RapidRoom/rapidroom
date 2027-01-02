import { afterEach, beforeEach, expect, it } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { type ImageFile, RawStatus, SortDirection } from '../../types/library';
import { type AppSettings, LibraryDisplayMode, LibraryViewMode } from '../../types/settings';
import { coverFirst, inShownOrder } from './shownOrder';

const library = useLibraryStore.getState();
const settings = useSettingsStore.getState();
const ui = useUIStore.getState();

const image = (path: string, taken: string | null = null, modified = 0) =>
  ({ path, modified, exif: taken ? { DateTimeOriginal: taken } : null, tags: null }) as unknown as ImageFile;

const show = (imageList: Array<ImageFile>, rest: Partial<typeof library> = {}) =>
  useLibraryStore.setState({ imageList, sortCriteria: { key: 'name', order: SortDirection.Ascending }, ...rest });

beforeEach(() => useUIStore.setState({ activeView: 'library' }));
afterEach(() => {
  useLibraryStore.setState(library, true);
  useSettingsStore.setState(settings, true);
  useUIStore.setState(ui, true);
});

it('puts photos clicked in any order in the order shown', () => {
  show(['/p/10.jpg', '/p/1.jpg', '/p/2.jpg'].map((path) => image(path)));
  const clicked = ['/p/10.jpg', '/p/2.jpg', '/p/1.jpg'];
  expect(inShownOrder(clicked)).toEqual(['/p/1.jpg', '/p/2.jpg', '/p/10.jpg']);
  expect(clicked[0]).toBe('/p/10.jpg');
  useLibraryStore.setState({ sortCriteria: { key: 'name', order: SortDirection.Descending } });
  expect(inShownOrder(['/p/2.jpg', '/p/1.jpg', '/p/10.jpg'])).toEqual(['/p/10.jpg', '/p/2.jpg', '/p/1.jpg']);
});

it('puts photos that are not shown last, by capture time', () => {
  show(
    [
      image('/p/a.jpg', '2026:01:01 12:00:00'),
      image('/p/b.jpg', '2026:01:01 10:00:00'),
      image('/p/c.jpg'),
      image('/p/d.cr2', '2026:01:01 15:00:00'),
      image('/p/e.cr2', '2026:01:01 14:00:00'),
    ].map((photo) => ({ ...photo, is_raw: photo.path.endsWith('.cr2') })),
    { filterCriteria: { ...library.filterCriteria, rawStatus: RawStatus.RawOnly } },
  );
  expect(inShownOrder(['/q/z.jpg', '/p/c.jpg', '/p/a.jpg', '/p/e.cr2', '/p/b.jpg', '/p/d.cr2'])).toEqual([
    '/p/d.cr2',
    '/p/e.cr2',
    '/p/b.jpg',
    '/p/a.jpg',
    '/p/c.jpg',
    '/q/z.jpg',
  ]);
});

it('goes folder by folder where the grid does, and not in Culling or the filmstrip', () => {
  show(
    [
      image('/p/10/a.jpg', null, 1),
      image('/p/2/b.jpg', null, 2),
      image('/p/10/c.jpg', null, 3),
      image('/p/d.jpg', null, 4),
    ],
    { currentFolderPath: '/p', sortCriteria: { key: 'date', order: SortDirection.Ascending } },
  );
  useSettingsStore.setState({ appSettings: { libraryViewMode: LibraryViewMode.Recursive } as AppSettings });
  const clicked = ['/p/10/c.jpg', '/p/d.jpg', '/p/2/b.jpg', '/p/10/a.jpg'];
  expect(inShownOrder(clicked)).toEqual(['/p/d.jpg', '/p/2/b.jpg', '/p/10/a.jpg', '/p/10/c.jpg']);
  const withoutFolders = ['/p/10/a.jpg', '/p/2/b.jpg', '/p/10/c.jpg', '/p/d.jpg'];
  useSettingsStore.setState((state) => ({
    appSettings: { ...state.appSettings!, libraryDisplayMode: LibraryDisplayMode.Cull },
  }));
  expect(inShownOrder(clicked)).toEqual(withoutFolders);
  useUIStore.setState({ activeView: 'editor' });
  expect(inShownOrder(clicked)).toEqual(withoutFolders);
});

it('keeps the photo clicked first as the cover of a stack', () => {
  show(['/p/1.jpg', '/p/2.jpg', '/p/3.jpg', '/p/4.jpg'].map((path) => image(path)));
  expect(coverFirst(['/p/3.jpg', '/p/4.jpg', '/p/1.jpg', '/p/2.jpg'])).toEqual([
    '/p/3.jpg',
    '/p/1.jpg',
    '/p/2.jpg',
    '/p/4.jpg',
  ]);
});
