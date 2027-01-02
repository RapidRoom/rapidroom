// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import MetadataPanel from '../MetadataPanel';
import { invoke, mockCommand } from '../../../../test/tauriMock';
import { useEditorStore } from '../../../../store/useEditorStore';
import { useLibraryStore } from '../../../../store/useLibraryStore';
import { useSettingsStore } from '../../../../store/useSettingsStore';
import { useOrganizeStore } from '../../../../store/useOrganizeStore';
import { useUIStore } from '../../../../store/useUIStore';
import { useVideoStore } from '../../../../store/useVideoStore';
import { buildLocationMenu } from '../../../../utils/rapidroom/locationMenu';
import { useCopiedLocation, type ShownLocation } from '../../../../utils/rapidroom/photoLocations';
import type { Coordinates } from '../../../../utils/rapidroom/parseLocation';
import {
  forgetLibraryChanges,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../../../../utils/libraryUndo';

vi.mock('react-i18next', async (original) => ({
  ...(await original<object>()),
  useTranslation: () => ({ t: (key: string) => key }),
}));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MUNICH = { lat: 48.137154, lon: 11.576124, alt: 519 };
const EXIF = {
  GPSLatitude: '48 deg 8 min 13.7544 sec',
  GPSLatitudeRef: 'N',
  GPSLongitude: '11 deg 34 min 34.0464 sec',
  GPSLongitudeRef: 'E',
  GPSImgDirection: '90',
};

type Own = { gps: Coordinates | null; removed: boolean };
/** Stands in for the .rrdata files and the photos' own GPS. */
let own: Record<string, Own>;
let files: Record<string, Coordinates>;
let node: HTMLElement;
let root: Root;

const shown = (path: string): ShownLocation => {
  const { gps, removed } = own[path] ?? { gps: null, removed: false };
  const inFile = !gps && !removed ? (files[path] ?? null) : null;
  return { gps: gps ?? inFile, fromFile: !!inFile, removed };
};

const image = (path: string, values = {}) => ({ path, exif: null, is_virtual_copy: false, ...values });

const open = async (paths: string[], images = paths.map((path) => image(path))) => {
  useLibraryStore.setState({ imageList: images, multiSelectedPaths: paths, libraryActivePath: paths[0] } as never);
  useEditorStore.setState({ selectedImage: { path: paths[0], exif: EXIF, isReady: true } } as never);
  await act(async () => root.render(<MetadataPanel />));
  await settle();
};

const answer = <T,>(command: string, handler: (args: T) => unknown) =>
  mockCommand(command, (args) => handler(args as T));

const settle = () => act(() => vi.advanceTimersByTimeAsync(200));

const field = () => node.querySelector<HTMLInputElement>('input[aria-label="photoLocation.enter"]')!;
const button = (id: string) => node.querySelector<HTMLButtonElement>(`button[aria-label="photoLocation.${id}"]`)!;
const map = () => node.querySelector('iframe');

const enter = async (text: string, key = 'Enter') => {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field(), text);
    field().dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => field().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })));
  await settle();
};

const writes = () => invoke.mock.calls.filter(([command]) => command === 'set_location_for_paths');

beforeEach(() => {
  vi.useFakeTimers();
  invoke.mockClear();
  forgetLibraryChanges();
  own = {};
  files = {};
  useCopiedLocation.setState({ gps: null });
  useSettingsStore.setState({ appSettings: { grouping: 'off' } } as never);
  useLibraryStore.setState({ offlineFolder: null, applyMetadataToStack: false, imageRatings: {} } as never);
  answer('load_locations_for_paths', ({ paths }: { paths: string[] }) =>
    Object.fromEntries(paths.map((path) => [path, shown(path)])),
  );
  answer('set_location_for_paths', ({ paths, gps }: { paths: string[]; gps: Coordinates | null }) => {
    const before = Object.fromEntries(paths.map((path) => [path, own[path] ?? { gps: null, removed: false }]));
    for (const path of paths) own[path] = { gps, removed: gps === null };
    return Object.fromEntries(paths.map((path) => [path, { from: own[path], to: before[path] }]));
  });
  answer('restore_places', ({ steps }: { steps: Record<string, { from: Own; to: Own }> }) => {
    for (const [path, { from, to }] of Object.entries(steps)) {
      expect(own[path]).toEqual(from);
      own[path] = to;
    }
    return { restored: Object.keys(steps), changed: [], unsaved: [] };
  });
  node = document.body.appendChild(document.createElement('div'));
  root = createRoot(node);
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.useRealTimers();
});

it('shows the location of the file, takes a map link, and removes it for good', async () => {
  files = { '/a.jpg': MUNICH };
  await open(['/a.jpg']);
  expect(field().value).toBe('48.137154, 11.576124');
  expect(node.textContent).toContain('519 m');
  expect(node.textContent).toContain('GPS Img Direction');
  expect(map()).not.toBeNull();

  await enter('https://www.google.com/maps/@-33.856784,151.215297,17z');
  expect(own['/a.jpg'].gps).toEqual({ lat: -33.856784, lon: 151.215297 });
  expect(field().value).toBe('-33.856784, 151.215297');
  expect(node.textContent).toContain('151.215297');
  // An edited location never goes to the map server, and the file's own GPS is not listed.
  expect(map()).toBeNull();
  expect(node.textContent).not.toContain('GPS Img Direction');

  await act(async () => button('remove').click());
  await settle();
  expect(own['/a.jpg']).toEqual({ gps: null, removed: true });
  expect(field().value).toBe('');
  expect(map()).toBeNull();
  expect(node.textContent).not.toContain('GPS Img Direction');
  expect(button('remove').disabled).toBe(true);
});

it('keeps a wrong entry with its reason and writes nothing; Escape brings the old one back', async () => {
  files = { '/a.jpg': MUNICH };
  await open(['/a.jpg']);
  for (const [text, reason] of [
    ['https://maps.app.goo.gl/AbCd', 'shortLink'],
    ['https://example.com/', 'link'],
    ['95, 10', 'range'],
    ['Marienplatz', 'unreadable'],
  ]) {
    await enter(text);
    expect(field().value).toBe(text);
    expect(node.querySelector('[role="alert"]')?.textContent).toBe(`photoLocation.errors.${reason}`);
  }
  await enter('half typed', 'Escape');
  expect(field().value).toBe('48.137154, 11.576124');
  expect(node.querySelector('[role="alert"]')).toBeNull();
  expect(writes()).toEqual([]);
});

it('changes a selection with different locations in one undo step', async () => {
  const paths = ['/a.jpg', '/b.jpg', '/c.jpg'];
  files = { '/a.jpg': MUNICH };
  own = { '/b.jpg': { gps: { lat: 1, lon: 2 }, removed: false } };
  const before = structuredClone(own['/b.jpg']);
  await open(paths);
  expect(field().value).toBe('');
  expect(field().placeholder).toBe('photoLocation.mixed');
  expect(map()).toBeNull();

  await enter('10, 20');
  expect(writes().map(([, args]) => args)).toEqual([{ paths, gps: { lat: 10, lon: 20 } }]);
  expect(field().value).toBe('10, 20');
  expect(useLibraryHistory.getState().past).toHaveLength(1);

  await act(async () => undoLibraryChange());
  await settle();
  expect(own['/b.jpg']).toEqual(before);
  expect(shown('/a.jpg').fromFile).toBe(true);
  expect(field().placeholder).toBe('photoLocation.mixed');
  await act(async () => redoLibraryChange());
  await settle();
  expect(field().value).toBe('10, 20');
});

it('never asks the map server for a location that was removed', async () => {
  const asked: string[] = [];
  const { setAttribute } = Element.prototype;
  const spy = vi.spyOn(Element.prototype, 'setAttribute').mockImplementation(function (this: Element, name, value) {
    if (this.tagName === 'IFRAME' && name === 'src') asked.push(value);
    setAttribute.call(this, name, value);
  });
  files = { '/a.jpg': MUNICH };
  own = { '/b.jpg': { gps: null, removed: true } };
  await open(['/a.jpg']);
  expect(asked).toHaveLength(1);
  // A photo that was open before comes back with its EXIF at once.
  useLibraryStore.setState({ multiSelectedPaths: ['/b.jpg'] } as never);
  await act(async () => useEditorStore.setState({ selectedImage: { path: '/b.jpg', exif: EXIF } } as never));
  await settle();
  // A clip or photo that is open inside a video project.
  useVideoStore.setState({ session: { kind: 'project' } } as never);
  useUIStore.setState({ activeView: 'editor' } as never);
  await settle();
  expect(node.querySelector('input[aria-label="photoLocation.enter"]')).toBeNull();
  expect(asked).toHaveLength(1);
  useVideoStore.setState({ session: null } as never);
  spy.mockRestore();
});

it('keeps the GPS rows of a file without a position', async () => {
  await open(['/a.jpg']);
  expect(field().value).toBe('');
  expect(node.textContent).toContain('GPS Img Direction');
});

it('reads a large selection only until two photos differ', async () => {
  const paths = Array.from({ length: 1000 }, (_, index) => `/${index}.jpg`);
  files = { '/3.jpg': MUNICH };
  await open(paths);
  expect(invoke.mock.calls.filter(([command]) => command === 'load_locations_for_paths')).toHaveLength(1);
  expect(field().placeholder).toBe('photoLocation.mixed');
});

it('copies from the clicked photo and pastes onto the selection with its RAW and JPEG partners', async () => {
  useSettingsStore.setState({ appSettings: { grouping: 'rawJpeg' } } as never);
  useOrganizeStore.setState({ metaRevision: 0 });
  own = { '/a.jpg': { gps: MUNICH, removed: false } };
  const images = [
    image('/a.jpg'),
    image('/b.ARW', { group_id: 'b' }),
    image('/b.jpg', { group_id: 'b' }),
    image('/c.jpg'),
  ];
  await open(['/b.jpg', '/c.jpg'], images);
  const t = ((key: string) => key) as never;
  const menu = () => buildLocationMenu(t, '/a.jpg', ['/b.jpg', '/c.jpg']).submenu;
  expect(menu()[1].disabled).toBe(true);
  await act(async () => menu()[0].onClick());
  expect(useCopiedLocation.getState().gps).toEqual(MUNICH);
  expect(menu()[1].disabled).toBe(false);
  await act(async () => menu()[1].onClick());
  await settle();
  const [[, args]] = writes();
  expect(args).toEqual({ paths: ['/b.jpg', '/c.jpg', '/b.ARW'], gps: MUNICH });
  expect(field().value).toBe('48.137154, 11.576124');
  expect(useLibraryHistory.getState().past).toHaveLength(1);
});

it('refuses a change in an offline folder', async () => {
  files = { '/a.jpg': MUNICH };
  await open(['/a.jpg']);
  useLibraryStore.setState({ offlineFolder: { path: '/' } } as never);
  await enter('10, 20');
  expect(writes()).toEqual([]);
  expect(field().value).toBe('48.137154, 11.576124');
});

it('waits for photos whose values are still being read', async () => {
  let read = (_images: unknown[]) => {};
  mockCommand('read_pending_values', () => new Promise((resolve) => (read = resolve)));
  await open(['/a.jpg'], [image('/a.jpg', { is_pending: true })]);
  await enter('10, 20');
  expect(writes()).toEqual([]);
  await act(async () => read([image('/a.jpg', { rating: 0 })]));
  await settle();
  expect(writes()).toHaveLength(1);
});
