// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import i18n from 'i18next';
import '../../i18n';
import SetLocationFromModal from './SetLocationFromModal';
import { invoke, mockCommand } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { PhotoMoment } from '../../utils/rapidroom/placeMatching';
import { moveWithEdits } from '../../utils/rapidroom/moveWithEdits';
import { openSetLocationFrom, useSetLocationFrom } from '../../utils/rapidroom/setLocationFrom';
import {
  forgetLibraryChanges,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../../utils/libraryUndo';

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), ask: vi.fn() }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOON = 1_730_808_000;
const TOKYO = 9 * 3600;
const moment = (path: string, seconds: number, values: Partial<PhotoMoment> = {}): PhotoMoment => ({
  path,
  utc: NOON + seconds,
  clock: NOON + seconds + TOKYO,
  here: null,
  gps: null,
  inFile: false,
  isRemoved: false,
  isAway: false,
  ...values,
});
const phone = (path: string, seconds: number, lat: number) =>
  moment(path, seconds, { gps: { lat, lon: 139.7, alt: 40 }, inFile: true });

let moments: Record<string, PhotoMoment>;
let node: HTMLElement;
let root: Root;

const body = () => document.body.textContent ?? '';
const settle = () => act(() => vi.advanceTimersByTimeAsync(400));
const button = (name: string) =>
  [...document.querySelectorAll<HTMLButtonElement>('button')].find((item) => item.textContent?.trim() === name)!;
const click = async (name: string) => {
  await act(async () => button(name).click());
  await settle();
};
const type = async (label: string, text: string) => {
  const input = [...document.querySelectorAll('label')]
    .find((item) => item.textContent?.includes(label))!
    .querySelector('input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
};
const placed = () => invoke.mock.calls.filter(([command]) => command === 'place_photos').map(([, args]) => args);
const NONE = { gps: null, removed: false };
const restored = () => invoke.mock.calls.filter(([command]) => command === 'restore_places').map(([, args]) => args);
const show = async (paths: string[]) => {
  await act(async () => openSetLocationFrom(paths));
  await settle();
};

beforeEach(async () => {
  vi.useFakeTimers();
  invoke.mockClear();
  forgetLibraryChanges();
  await i18n.changeLanguage('en');
  moments = {
    '/trip/camera1.ARW': moment('/trip/camera1.ARW', 300),
    '/trip/camera2.ARW': moment('/trip/camera2.ARW', 3600),
    '/trip/phone.HEIC': phone('/trip/phone.HEIC', 0, 35.5),
  };
  useSettingsStore.setState({ appSettings: { grouping: 'off' } } as never);
  useLibraryStore.setState({
    offlineFolder: null,
    applyMetadataToStack: false,
    imageList: Object.keys(moments).map((path) => ({ path, exif: null, is_virtual_copy: false })),
    multiSelectedPaths: [],
  } as never);
  mockCommand('read_photo_moments', (args) =>
    (args as { paths: string[] }).paths.map((path) => moments[path] ?? moment(path, 0, { isAway: true })),
  );
  mockCommand('get_card_preview', () => Promise.reject(new Error('none')));
  mockCommand('place_photos', (args) => {
    const places = Object.entries((args as { places: Record<string, { gps: object; seen: object }> }).places);
    return {
      before: Object.fromEntries(places.map(([path, { seen }]) => [path, seen])),
      after: Object.fromEntries(places.map(([path, { gps }]) => [path, { gps, removed: false }])),
      changed: [],
      unsaved: [],
    };
  });
  mockCommand('restore_places', (args) => ({
    restored: Object.keys((args as { steps: object }).steps),
    changed: [],
    unsaved: [],
  }));
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<SetLocationFromModal />));
});

afterEach(async () => {
  await act(async () => {
    useSetLocationFrom.setState({ paths: null });
    root.unmount();
  });
  node.remove();
  forgetLibraryChanges();
  toast.dismiss();
  vi.useRealTimers();
});

it('shows each place before anything is saved, and saves them as one undo step', async () => {
  await show(['/trip/camera1.ARW', '/trip/camera2.ARW', '/trip/phone.HEIC']);
  expect(body()).toContain('Photos with a place: 1. Without: 2.');
  expect(body()).toContain('5 min away');
  expect(body()).toContain('No place near in time60 min away');
  expect(body()).toContain('Known place');
  expect(body()).toContain('the camera recorded its time zone: 2');
  expect(placed()).toEqual([]);

  await type('Longest gap', '60');
  await click('Set Locations (2)');
  const gps = { lat: 35.5, lon: 139.7, alt: 40 };
  const place = { gps, seen: NONE };
  expect(placed()).toEqual([{ places: { '/trip/camera1.ARW': place, '/trip/camera2.ARW': place } }]);
  expect(useSetLocationFrom.getState().paths).toBeNull();
  expect(useLibraryHistory.getState().past).toHaveLength(1);

  await act(() => undoLibraryChange());
  const set = { gps, removed: false };
  const back = { from: set, to: NONE };
  const again = { from: NONE, to: set };
  await act(() => redoLibraryChange());
  expect(restored()).toEqual([
    { steps: { '/trip/camera1.ARW': back, '/trip/camera2.ARW': back } },
    { steps: { '/trip/camera1.ARW': again, '/trip/camera2.ARW': again } },
  ]);
  expect(placed()).toHaveLength(1);
});

it('asks a location filter again as soon as the places are saved, and after Undo', async () => {
  const searches = () => invoke.mock.calls.filter(([command]) => command === 'library_query').length;
  mockCommand('library_query', () => ['/trip/camera1.ARW']);
  useLibraryStore.setState({
    currentFolderPath: '/trip',
    searchCriteria: { tags: [], text: 'gps:no', mode: 'OR' },
  } as never);
  await show(['/trip/camera1.ARW']);
  expect(searches()).toBe(0);
  await click('Set Locations (1)');
  expect(searches()).toBe(1);
  await act(() => undoLibraryChange());
  await settle();
  expect(searches()).toBe(2);
  useLibraryStore.setState({ currentFolderPath: null, searchCriteria: { tags: [], text: '', mode: 'OR' } } as never);
});

it('names the photos that could not be saved and undoes only the others', async () => {
  const error = vi.spyOn(toast, 'error');
  vi.spyOn(console, 'error').mockImplementation(() => {});
  mockCommand('place_photos', () => ({
    before: { '/trip/camera1.ARW': NONE },
    after: { '/trip/camera1.ARW': NONE },
    changed: [],
    unsaved: [{ path: '/trip/camera2.ARW', reason: 'Permission denied' }],
  }));
  await show(['/trip/camera1.ARW', '/trip/camera2.ARW']);
  await type('Longest gap', '60');
  await click('Set Locations (2)');
  expect(String(error.mock.calls[0][0])).toContain('camera2.ARW');
  await act(() => undoLibraryChange());
  expect(restored()).toEqual([{ steps: { '/trip/camera1.ARW': { from: NONE, to: NONE } } }]);
});

it('tells which photos got another place meanwhile, and Undo of the others takes no earlier step with it', async () => {
  const info = vi.spyOn(toast, 'info');
  const earlier = vi.fn(async () => {});
  recordLibraryChange({ label: 'earlier', undo: earlier, redo: earlier });
  moments['/trip/camera2.ARW'] = moment('/trip/camera2.ARW', 300, { gps: { lat: 1, lon: 2 } });
  mockCommand('place_photos', () => ({
    before: { '/trip/camera1.ARW': NONE },
    after: { '/trip/camera1.ARW': NONE },
    changed: ['/trip/camera2.ARW'],
    unsaved: [],
  }));
  await show(['/trip/camera1.ARW', '/trip/camera2.ARW']);
  await act(async () =>
    [...document.querySelectorAll('label')]
      .find((label) => label.textContent === 'Replace existing locations')!
      .querySelector('input')!
      .click(),
  );
  await click('Set Locations (2)');
  // What the window showed goes along, also for a photo whose place is replaced.
  const { places } = placed()[0] as { places: Record<string, { seen: unknown }> };
  expect(places['/trip/camera2.ARW'].seen).toEqual({ gps: { lat: 1, lon: 2 }, removed: false });
  const text = (name: string) => `Location changed in the meantime, so it stays: 1 (${name})`;
  expect(info.mock.calls).toEqual([[text('camera2.ARW')]]);

  mockCommand('restore_places', () => ({ restored: [], changed: ['/trip/camera1.ARW'], unsaved: [] }));
  await act(() => undoLibraryChange());
  await settle();
  expect(Object.keys((restored()[0] as { steps: object }).steps)).toEqual(['/trip/camera1.ARW']);
  expect(info.mock.calls.at(-1)).toEqual([text('camera1.ARW')]);
  expect(earlier).not.toHaveBeenCalled();
  expect(useLibraryHistory.getState().past).toHaveLength(1);
});

it('only redoes places that Undo actually restored', async () => {
  const first = '/trip/camera1.ARW';
  const second = '/trip/camera2.ARW';
  await show([first, second]);
  await type('Longest gap', '60');
  await click('Set Locations (2)');
  mockCommand('restore_places', () => ({ restored: [first], changed: [second], unsaved: [] }));
  await act(() => undoLibraryChange());
  await act(() => redoLibraryChange());
  expect(Object.keys((restored()[1] as { steps: object }).steps)).toEqual([first]);
});

it('takes the clock correction from two photos of the same moment', async () => {
  moments['/trip/camera1.ARW'] = moment('/trip/camera1.ARW', 0, { utc: null, clock: NOON - 10 * 3600 + 12 });
  await show(['/trip/camera1.ARW']);
  expect(button('Set Locations (0)').disabled).toBe(true);
  expect(body()).toContain('same local time as the phone');
  await click('From Two Photos…');
  const row = (name: string) =>
    [...document.querySelectorAll<HTMLButtonElement>('button[aria-pressed]')].find((item) =>
      item.textContent?.includes(name),
    )!;
  await act(async () => row('camera1').click());
  await act(async () => row('phone').click());
  await click('Use +18:59:48');
  expect(button('Set Locations (1)').disabled).toBe(false);
  await type('Clock correction', 'nine');
  expect(button('Set Locations (0)').disabled).toBe(true);
});

it('leaves a photo alone whose location was removed, until "replace" is ticked', async () => {
  moments['/trip/camera1.ARW'] = moment('/trip/camera1.ARW', 300, { isRemoved: true });
  await show(['/trip/camera1.ARW']);
  expect(body()).toContain('Location removed');
  expect(button('Set Locations (0)').disabled).toBe(true);
  await act(async () => document.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click());
  expect(button('Set Locations (1)').disabled).toBe(false);
});

it.each(['standard', 'classic'])(
  'leaves the tick to the user when a flight makes a place unsure (%s)',
  async (preset) => {
    useSettingsStore.setState({ appSettings: { grouping: 'off', workspacePreset: preset } } as never);
    const noZone = (name: string, seconds: number) => {
      moments[`/trip/${name}`] = moment(`/trip/${name}`, seconds, { utc: null });
    };
    noZone('camera1.ARW', 120);
    noZone('camera2.ARW', 180);
    noZone('later.ARW', 5400);
    const honolulu = (name: string, seconds: number) => {
      moments[name] = {
        ...phone(name, seconds, 21.3),
        utc: NOON + seconds + 19 * 3600,
        gps: { lat: 21.3, lon: -157.9 },
      };
    };
    honolulu('/trip/hawaii1.HEIC', 600);
    honolulu('/trip/hawaii2.HEIC', 5400);
    useLibraryStore.setState({
      imageList: Object.keys(moments).map((path) => ({ path, exif: null, is_virtual_copy: false })),
    } as never);
    const tick = (name: string) => document.querySelector<HTMLInputElement>(`input[aria-label="${name}"]`)!;
    await show(['/trip/camera1.ARW', '/trip/camera2.ARW', '/trip/later.ARW']);
    expect(body()).toContain('2 min away · places far apart fit this time');
    expect(body()).toContain('Unsure: 2.');
    expect(['camera1.ARW', 'camera2.ARW', 'later.ARW'].map((name) => tick(name).checked)).toEqual([false, false, true]);
    expect(button('Set Locations (1)').disabled).toBe(false);

    await act(async () => tick('camera1.ARW').click());
    await act(async () => tick('later.ARW').click());
    expect(button('Set Locations (1)').disabled).toBe(false);
    // Another place: the tick was not for that one. What was taken out stays out.
    await type('Clock correction', '+0:07');
    expect(tick('camera1.ARW').checked).toBe(false);
    expect(tick('later.ARW').checked).toBe(false);
    await type('Clock correction', '');
    expect(tick('camera1.ARW').checked).toBe(true);
    await click('Set Locations (1)');
    expect(placed()).toEqual([
      { places: { '/trip/camera1.ARW': { gps: { lat: 35.5, lon: 139.7, alt: 40 }, seen: NONE } } },
    ]);
  },
);

it('takes a correction of years from two photos', async () => {
  const late = -5 * 365 * 24 * 3600;
  moments['/trip/camera1.ARW'] = moment('/trip/camera1.ARW', late);
  await show(['/trip/camera1.ARW']);
  await click('From Two Photos…');
  for (const name of ['camera1', 'phone']) {
    const rows = [...document.querySelectorAll<HTMLButtonElement>('button[aria-pressed]')];
    await act(async () => rows.find((item) => item.textContent?.includes(name))!.click());
  }
  await click('Use +43800:00');
  expect(button('Set Locations (1)').disabled).toBe(false);
});

it('turns a calm spinner, without a live blur behind it, while it reads (#1401)', async () => {
  mockCommand('read_photo_moments', () => new Promise(() => {}));
  await show(['/trip/camera1.ARW']);
  expect(document.querySelector('[role="status"] [data-calm-spinner]')).not.toBeNull();
  expect(document.querySelector('.animate-spin')).toBeNull();
  expect(document.querySelector('.backdrop-blur-xs')!.className).toContain(
    'has-[[data-calm-spinner]]:backdrop-blur-none',
  );
});

it('reads a GPX track, and says why there is nothing to set', async () => {
  vi.mocked(open).mockResolvedValueOnce(['/tracks/day.gpx']);
  mockCommand('read_gpx_points', () => ({ points: [[NOON + 240, 35, 139, null, 1]], leftOut: 3 }));
  await show(['/trip/camera1.ARW']);
  await click('GPX Track…');
  expect(invoke).toHaveBeenCalledWith('read_gpx_points', { paths: ['/tracks/day.gpx'] });
  expect(body()).toContain('Track points: 1. Left out, without a time or place: 3.');
  expect(body()).toContain('1 min away');
  expect(button('From Two Photos…').disabled).toBe(true);

  vi.mocked(open).mockResolvedValueOnce(['/tracks/broken.gpx']);
  mockCommand('read_gpx_points', () => Promise.reject('broken.gpx: This is not a GPX file'));
  await click('GPX Track…');
  expect(document.querySelector('[role="alert"]')?.textContent).toBe('broken.gpx: This is not a GPX file');

  vi.mocked(open).mockResolvedValueOnce('/phone');
  mockCommand('list_photos_below', () => ['/phone/gone.jpg']);
  await click('Folder…');
  expect(body()).toContain('None of these photos has a place.');
  expect(body()).toContain('Could not be read: 1');
  expect(button('Set Locations (0)').disabled).toBe(true);
});

it('follows a rename that ends while the window is open', async () => {
  await show(['/trip/camera1.ARW', '/trip/phone.HEIC']);
  await act(() =>
    moveWithEdits(
      ['/trip/camera1.ARW'],
      async () => {},
      () => ({ '/trip/camera1.ARW': '/trip/Kyoto 1.ARW' }),
    ),
  );
  await click('Set Locations (1)');
  expect(placed()).toEqual([
    { places: { '/trip/Kyoto 1.ARW': { gps: { lat: 35.5, lon: 139.7, alt: 40 }, seen: NONE } } },
  ]);
});

it('gives no place to a photo that got the name of a chosen one', async () => {
  const problem = vi.spyOn(toast, 'error');
  await show(['/trip/camera1.ARW', '/trip/phone.HEIC']);
  await act(() =>
    moveWithEdits(
      ['/trip/camera2.ARW'],
      async () => {},
      () => ({ '/trip/camera2.ARW': '/trip/camera1.ARW' }),
    ),
  );
  await click('Set Locations (1)');
  expect(placed()).toEqual([]);
  expect(problem).toHaveBeenCalledOnce();
});
