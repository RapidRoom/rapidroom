// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import LibraryPresentation from '../components/panel/library/LibraryPresentation';
import { useUIStore } from '../store/useUIStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { comboMapFor, KEYBIND_DEFINITIONS, getEffectiveCombo } from '../utils/keyboardUtils';
import { presentationAction } from '../utils/libraryPresentation';
import type { ImageFile } from '../types/library';

const setFullscreen = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock('@tauri-apps/api/window', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  getCurrentWindow: () => ({ isFullscreen: vi.fn().mockResolvedValue(false), setFullscreen }),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const images = ['/a.raw', '/b.raw', '/c.raw'].map(
  (path) =>
    ({
      path,
      is_raw: true,
      is_video: false,
      is_edited: false,
      is_virtual_copy: false,
      is_cloud_placeholder: false,
      modified: 0,
      rating: 0,
      flag: null,
      tags: null,
      exif: null,
      group_id: null,
    }) satisfies ImageFile,
);
const initialUI = useUIStore.getState();
const initialLibrary = useLibraryStore.getState();
const initialProcess = useProcessStore.getState();
const initialSettings = useSettingsStore.getState();
const noop = vi.fn();
const requestThumbnails = vi.fn();
const decode = vi.fn<(src: string) => Promise<void>>();
let root: Root;
let node: HTMLDivElement;

function Harness() {
  useKeyboardShortcuts({
    sortedImageList: images,
    handleBackToLibrary: noop,
    handleDeleteSelected: noop,
    handleDeleteRejected: noop,
    handleGoHome: noop,
    handleImageSelect: noop,
    handlePasteFiles: noop,
    handleZoomChange: noop,
  });
  const session = useUIStore((state) => state.libraryPresentation);
  return (
    <>
      <div data-testid="grid" />
      {session && <LibraryPresentation session={session} requestThumbnails={requestThumbnails} />}
    </>
  );
}

beforeEach(async () => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  decode.mockReset().mockResolvedValue(undefined);
  vi.stubGlobal(
    'Image',
    class {
      src = '';
      decode = () => decode(this.src);
      removeAttribute = vi.fn();
    },
  );
  Object.defineProperties(HTMLDialogElement.prototype, {
    showModal: { value: vi.fn(), configurable: true },
    close: { value: vi.fn(), configurable: true },
  });
  useUIStore.setState({ ...initialUI, activeView: 'library' });
  useSettingsStore.setState({ ...initialSettings, osPlatform: 'linux' });
  useLibraryStore.setState({
    ...initialLibrary,
    imageList: images,
    libraryActivePath: '/a.raw',
    multiSelectedPaths: ['/a.raw', '/c.raw'],
  });
  useProcessStore.setState({
    ...initialProcess,
    mediumThumbnails: Object.fromEntries(images.map(({ path }) => [path, `${path}.jpg`])),
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  useUIStore.setState(initialUI, true);
  useLibraryStore.setState(initialLibrary, true);
  useProcessStore.setState(initialProcess, true);
  useSettingsStore.setState(initialSettings, true);
});

const key = (code: string, value: string, repeat = false) =>
  new KeyboardEvent('keydown', { code, key: value, bubbles: true, cancelable: true, repeat });
const press = (code: string, value: string, repeat = false) =>
  act(async () => {
    window.dispatchEvent(key(code, value, repeat));
  });
const tick = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
const session = () => useUIStore.getState().libraryPresentation;

it('releases the thumbnails of the photos it moved past (#1092)', async () => {
  const release = vi.fn();
  requestThumbnails.mockReturnValue(release);
  await press('KeyF', 'f');
  await press('ArrowRight', 'ArrowRight');
  const asked = requestThumbnails.mock.calls.length;
  expect(asked).toBeGreaterThan(1);
  expect(release).toHaveBeenCalledTimes(asked - 1);
  requestThumbnails.mockReset();
});

it('keeps the grid, routes culling to the visible slide, and closes without falling through to library keys', async () => {
  const grid = node.querySelector('[data-testid="grid"]');
  await press('KeyF', 'f');
  expect(node.querySelector('[data-testid="grid"]')).toBe(grid);
  expect(session()?.readyPath).toBe('/a.raw');
  await press('KeyF', 'f', true);
  await press('ArrowRight', 'ArrowRight');
  expect(session()?.readyPath).toBe('/b.raw');
  await press('KeyP', 'p');
  await press('Digit5', '5');
  await press('Digit6', '6');
  await press('KeyX', 'x');
  await press('KeyU', 'u');
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ['set_flag_for_paths', { paths: ['/b.raw'], flag: 'pick' }],
    ['set_rating_for_paths', { paths: ['/b.raw'], rating: 5 }],
    ['set_color_label_for_paths', { paths: ['/b.raw'], color: 'red' }],
    ['set_flag_for_paths', { paths: ['/b.raw'], flag: 'reject' }],
    ['set_flag_for_paths', { paths: ['/b.raw'], flag: null }],
  ]);
  expect(useLibraryStore.getState().multiSelectedPaths).toEqual(['/a.raw', '/c.raw']);
  await press('F11', 'F11');
  expect(setFullscreen).toHaveBeenCalledWith(true);
  await press('Escape', 'Escape');
  expect(session()).toBeNull();
  expect(node.querySelector('[data-testid="grid"]')).toBe(grid);
  expect(noop).not.toHaveBeenCalled();
});

it('ignores culling while a different slide is still decoding', async () => {
  await press('KeyF', 'f');
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  decode.mockImplementation((src) => (src === '/b.raw.jpg' ? pending : Promise.resolve()));
  await press('ArrowRight', 'ArrowRight');
  await press('KeyP', 'p');
  expect(invoke).not.toHaveBeenCalled();
  await act(async () => finish());
  await press('KeyP', 'p');
  expect(invoke).toHaveBeenCalledExactlyOnceWith('set_flag_for_paths', { paths: ['/b.raw'], flag: 'pick' });
});

it('honours the selected interval and loop, and cancels timers on pause and exit', async () => {
  await press('KeyF', 'f');
  const select = document.querySelector('dialog select') as HTMLSelectElement;
  expect([...select.options].map((option) => option.value)).toEqual(['2', '3', '5', '10']);
  await act(async () => {
    select.value = '2';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await press('Space', ' ');
  await press('ArrowLeft', 'ArrowLeft');
  await tick(1999);
  expect(session()?.index).toBe(0);
  await tick(1);
  expect(session()?.index).toBe(1);
  await press('Space', ' ');
  await tick(4000);
  expect(session()?.index).toBe(1);
  await act(async () => {
    document.querySelector<HTMLButtonElement>('dialog [aria-label="library.presentation.loop"]')!.click();
  });
  await press('Space', ' ');
  await tick(2000);
  expect(session()?.index).toBe(2);
  await tick(2000);
  expect(session()?.index).toBe(0);
  await press('KeyF', 'f');
  await tick(4000);
  expect(session()).toBeNull();
  await press('KeyF', 'f');
  await press('ArrowRight', 'ArrowRight');
  await press('Space', ' ');
  await tick(3000);
  expect(session()?.index).toBe(2);
  await tick(3000);
  expect(session()).toMatchObject({ index: 2, playing: false });
});

it.each(['linux', 'windows', 'macos'])('preserves the photo keymap and Lightroom overrides on %s', (platform) => {
  const colors = ['red', 'yellow', 'green', 'blue'];
  const lightroom = Object.fromEntries(colors.map((color, index) => [`color_label_${color}`, [`Digit${index + 6}`]]));
  lightroom.cycle_zoom = ['KeyZ'];
  const expected = [
    ['KeyF', 'f', 'toggle_fullscreen'],
    ['F11', 'F11', 'toggle_window_fullscreen'],
    ['KeyP', 'p', 'flag_pick'],
    ['KeyX', 'x', 'flag_reject'],
    ['KeyU', 'u', 'unflag'],
    ...[1, 2, 3, 4, 5].map((digit) => [`Digit${digit}`, String(digit), `rate_${digit}`]),
    ...colors.map((color, index) => [`Digit${index + 6}`, String(index + 6), `color_label_${color}`]),
  ];
  for (const overrides of [undefined, lightroom]) {
    const bindings = comboMapFor('photo', overrides, platform);
    for (const [code, value, name] of expected) {
      expect(presentationAction(key(code, value), bindings, overrides, platform)).toBe(name);
      const matches = KEYBIND_DEFINITIONS.filter(
        (def) => (def.context ?? 'photo') === 'photo' && getEffectiveCombo(def, overrides, platform).join('+') === code,
      );
      expect(matches.map((def) => def.action)).toEqual(bindings.has(code) ? [name] : []);
    }
  }
  const custom = { open_image: ['Digit6'], color_label_yellow: [] };
  const bindings = comboMapFor('photo', custom, platform);
  expect(presentationAction(key('Digit6', '6'), bindings, custom, platform)).toBeUndefined();
  expect(presentationAction(key('Digit7', '7'), bindings, custom, platform)).toBeUndefined();
});

it('returns focus to the stage after a HUD control is used, so arrows and Space keep working', async () => {
  await press('KeyF', 'f');
  const select = document.querySelector('dialog select') as HTMLSelectElement;
  const next = document.querySelector<HTMLButtonElement>('dialog [aria-label="library.presentation.next"]')!;
  const fire = (code: string, value: string) =>
    act(async () => {
      (document.activeElement ?? document.body).dispatchEvent(key(code, value));
    });
  select.focus();
  await act(async () => {
    select.value = '5';
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
  expect(document.activeElement).not.toBe(select);
  await fire('ArrowRight', 'ArrowRight');
  expect(session()?.index).toBe(1);
  next.focus();
  await act(async () => next.click());
  expect(session()?.index).toBe(2);
  expect(document.activeElement).not.toBe(next);
  await fire('Space', ' ');
  expect(session()?.playing).toBe(true);
});

it('clears a rating when its key is pressed on a photo that already has it, like the grid', async () => {
  useLibraryStore.setState({ imageRatings: { '/a.raw': 3 } });
  await press('KeyF', 'f');
  await press('Digit3', '3');
  expect(invoke).toHaveBeenCalledExactlyOnceWith('set_rating_for_paths', { paths: ['/a.raw'], rating: 0 });
});

it('shows a loading state, not a failure, and holds autoplay while a thumbnail is still being generated', async () => {
  useProcessStore.setState({ mediumThumbnails: {}, thumbnails: {} });
  await press('KeyF', 'f');
  await press('Space', ' ');
  await tick(6000);
  expect(session()).toMatchObject({ index: 0, playing: true });
  expect(document.querySelector('dialog [aria-busy="true"]')).not.toBeNull();
  expect(document.querySelector('dialog')!.textContent).not.toContain('previewUnavailable');
  await act(async () => useProcessStore.setState({ mediumThumbnails: { '/a.raw': '/a.raw.jpg' } }));
  expect(session()?.readyPath).toBe('/a.raw');
  await tick(2999);
  expect(session()?.index).toBe(0);
  await tick(1);
  expect(session()?.index).toBe(1);
});
