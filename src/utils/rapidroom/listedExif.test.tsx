// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { TFunction } from 'i18next';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { exifItems, photoItems, captureDateItem } from '../../components/panel/editor/ExifIcons';
import { computeSortedLibrary } from '../../hooks/useSortedLibrary';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useMetadataFile } from '../../store/videoIntegration';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { type ImageFile } from '../../types/library';
import { useDateMismatchCounts, useFolderDateStore } from '../folderDates';
import { shootingInfoParts } from '../shootingInfo';
import { clearThumbnailQueue, forgetNames, loadExif } from '../thumbnails';
import { addListedExif, LISTED_EXIF_FIELDS, showListedExif, startListedExif } from './listedExif';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const library = useLibraryStore.getState();
const photo = (path: string) => ({ path, is_raw: true, modified: 0 }) as ImageFile;
const exifOf = () => useLibraryStore.getState().exifByPath;
const complete = { Model: 'ILCE-7CM2', FNumber: 'f/2.8', GPSLatitude: '35 deg 1 min 2 sec', Artist: 'Somebody' };

beforeEach(() => {
  startListedExif();
  mockCommand('update_thumbnail_queue', () => undefined);
  // As `read_exif_for_paths` answers.
  mockCommand(Invokes.ReadExifForPaths, (args) => {
    const { paths, fields } = args as { paths: string[]; fields?: string[] };
    const values = Object.fromEntries(Object.entries(complete).filter(([key]) => fields?.includes(key) ?? true));
    return Object.fromEntries(paths.map((path) => [path, values]));
  });
});

afterEach(() => {
  clearThumbnailQueue();
  resetTauriMock();
  useLibraryStore.setState(library, true);
  useFolderDateStore.setState({ rootsKey: '', windows: {} });
  vi.restoreAllMocks();
});

/** Draws `use` in a component and counts how often. */
async function draw<T>(use: () => T) {
  const drawn: T[] = [];
  const Probe = () => (drawn.push(use()), null);
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Probe />));
  return { drawn, close: () => act(async () => root.unmount()) };
}

it('keeps every field that the search, sorting, date check and badges read', () => {
  const read = new Set<string>();
  const watched = (values: Record<string, string>) =>
    new Proxy(values, { get: (target, key) => (read.add(String(key)), target[String(key)]) });
  const t = ((key: string) => key) as unknown as TFunction;
  const empty = watched({});
  const clip = watched({ FrameRate: '25' });
  for (const exif of [
    empty,
    clip,
    watched({ DateTimeOriginal: '2026:10:19 10:00:00' }),
    watched({ CreateDate: '2026:10:19 10:00:00' }),
  ]) {
    exifItems(exif, t);
    photoItems(exif, t);
    captureDateItem(exif, t, 0);
    shootingInfoParts(exif);
  }
  const image = photo('/p/2026-10-19/a.ARW');
  const sortKeys = ['date_taken', 'folder_date', 'iso', 'shutter_speed', 'aperture', 'focal_length'];
  const fields = ['iso', 'aperture', 'f', 'shutter', 's', 'focal', 'mm', 'camera', 'make', 'model', 'lens'];
  for (const key of sortKeys) {
    computeSortedLibrary(
      {
        ...library,
        currentFolderPath: '/p',
        imageList: [image, photo('/p/b.ARW')],
        exifByPath: { [image.path]: empty },
        searchCriteria: { tags: fields.map((field) => `${field}:1`), text: '', mode: 'OR' },
        sortCriteria: { key, order: 'asc' },
      },
      {},
    );
  }
  expect([...read].filter((key) => !LISTED_EXIF_FIELDS.includes(key))).toEqual([]);
  // The test would say nothing if the readers had not run.
  expect([...read]).toEqual(expect.arrayContaining(['LensMake', 'Lens', 'ISO', 'BitRate', 'OffsetTimeDigitized']));
});

it('keeps only the short values of the photos in a folder', async () => {
  await loadExif(['/p/a.ARW']);
  expect(exifOf()).toEqual({ '/p/a.ARW': { Model: 'ILCE-7CM2', FNumber: 'f/2.8' } });
});

it('shows a folder of 50,000 photos in few steps, and none is left out', () => {
  vi.spyOn(performance, 'now').mockReturnValue(0);
  startListedExif();
  const shown = vi.fn();
  const stop = useLibraryStore.subscribe(shown);
  for (let step = 0; step < 200; step++) {
    addListedExif(Object.fromEntries(Array.from({ length: 250 }, (_, i) => [`/p/${step * 250 + i}`, { ISO: '100' }])));
    if (step === 0) expect(Object.keys(exifOf())).toHaveLength(250);
  }
  showListedExif();
  stop();
  expect(Object.keys(exifOf())).toHaveLength(50_000);
  expect(shown.mock.calls.length).toBeLessThan(30);
});

it('shows what a slow drive has given so far every five seconds', () => {
  const now = vi.spyOn(performance, 'now').mockReturnValue(0);
  startListedExif();
  addListedExif(Object.fromEntries(Array.from({ length: 1000 }, (_, i) => [`/p/${i}`, {}])));
  addListedExif({ '/p/late': {} });
  expect(exifOf()['/p/late']).toBeUndefined();
  now.mockReturnValue(5000);
  addListedExif({ '/p/later': {} });
  expect(exifOf()).toMatchObject({ '/p/late': {}, '/p/later': {} });
});

it('shows what it has after five seconds while the drive gives nothing more', () => {
  vi.useFakeTimers();
  try {
    startListedExif();
    const folder = Object.fromEntries(Array.from({ length: 1000 }, (_, i) => [`/p/${i}`, {}]));
    addListedExif(folder);
    vi.advanceTimersByTime(3000);
    addListedExif({ '/p/late': {} });
    vi.advanceTimersByTime(1900);
    expect(exifOf()['/p/late']).toBeUndefined();
    vi.advanceTimersByTime(200);
    expect(exifOf()['/p/late']).toEqual({});

    // Another folder was opened meanwhile, and its listing has not arrived.
    let isCurrent = true;
    addListedExif({ '/p/old': {} }, () => isCurrent);
    isCurrent = false;
    vi.advanceTimersByTime(10_000);
    showListedExif();
    expect(exifOf()['/p/old']).toBeUndefined();

    // Its listing has arrived.
    addListedExif(folder);
    addListedExif({ '/p/old': {} });
    startListedExif();
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    vi.useRealTimers();
  }
});

it('does not give a renamed photo the camera data that was read under its old name', () => {
  addListedExif(Object.fromEntries(Array.from({ length: 1000 }, (_, i) => [`/p/${i}`, {}])));
  addListedExif({ '/p/a.ARW': { Model: 'another photo' } });
  forgetNames(['/p/a.ARW']);
  showListedExif();
  expect(exifOf()['/p/a.ARW']).toBeUndefined();
});

it('draws the date check again only when a count changes', async () => {
  const images = ['a', 'b', 'c'].map((name) => photo(`/p/2026-10-19/${name}.ARW`));
  useFolderDateStore.setState({
    windows: { '/p/2026-10-19': { start: '2026-10-19T00:00:00', end: '2026-10-20T04:00:00' } },
  });
  const { drawn, close } = await draw(() => useDateMismatchCounts(images, undefined));
  const draws = drawn.length;
  const take = (path: string, day: string) =>
    act(async () => {
      addListedExif({ [path]: { DateTimeOriginal: `2026:10:${day} 10:00:00` } });
      showListedExif();
    });
  await take(images[0].path, '19');
  await take(images[1].path, '19');
  expect(drawn).toHaveLength(draws);
  await take(images[2].path, '25');
  expect(drawn).toHaveLength(draws + 1);
  expect(drawn.at(-1)).toEqual({ total: 1, byFolder: { '/p/2026-10-19': 1 } });
  await close();
});

it('reads the complete camera data for the photo in the metadata panel, and again after a change', async () => {
  const path = '/p/a.ARW';
  await loadExif([path]);
  useEditorStore.setState({ selectedImage: null });
  useLibraryStore.setState({ libraryActivePath: path, imageList: [photo(path)] });
  const { drawn, close } = await draw(useMetadataFile);
  expect(drawn.at(-1)?.file).toMatchObject({ path, exif: complete });
  expect(exifOf()[path]).not.toHaveProperty('Artist');

  mockCommand(Invokes.ReadExifForPaths, () => ({ [path]: { ...complete, Artist: 'Somebody else' } }));
  await act(async () => useLibraryStore.setState({ exifByPath: { [path]: { Model: 'ILCE-7CM2' } } }));
  expect(drawn.at(-1)?.file?.exif).toMatchObject({ Artist: 'Somebody else' });
  await close();
});
