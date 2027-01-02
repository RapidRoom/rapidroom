// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useLibraryActions } from './useLibraryActions';
import { useSortedLibrary } from './useSortedLibrary';
import CullingView from '../components/panel/library/CullingView';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { reviewViewId } from '../store/useReviewStore';
import { executeAppAction } from '../utils/appActions';
import { undoLibraryChange, useLibraryHistory } from '../utils/libraryUndo';
import { FlagStatus, ImageFlag, type ImageFile } from '../types/library';
import { LibraryDisplayMode, type AppSettings } from '../types/settings';

vi.mock('@tauri-apps/api/core', async (original) => ({
  ...(await original<typeof import('@tauri-apps/api/core')>()),
  invoke: vi.fn(async () => undefined),
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const [A, B, C, D, E] = ['/a.jpg', '/b.jpg', '/c.jpg', '/d.jpg', '/e.jpg'];
const PHOTOS = [A, B, C, D, E];
const initial = {
  ui: useUIStore.getState(),
  library: useLibraryStore.getState(),
  settings: useSettingsStore.getState(),
};
const noop = vi.fn();
let root: Root;
let node: HTMLDivElement;

function Harness() {
  const { displayList: images } = useSortedLibrary();
  const library = useLibraryStore();
  const isCulling = useSettingsStore((s) => s.appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull);
  const { handleLibraryImageSingleClick } = useLibraryActions(noop);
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
  return isCulling ? (
    <CullingView
      imageList={images}
      multiSelectedPaths={library.multiSelectedPaths}
      activePath={library.libraryActivePath}
      imageRatings={library.imageRatings}
      onImageClick={handleLibraryImageSingleClick}
      onContextMenu={noop}
    />
  ) : null;
}

const show = async (selected: string[], active: string, settings: Partial<AppSettings> = {}) => {
  useSettingsStore.setState({
    osPlatform: 'linux',
    appSettings: { libraryDisplayMode: LibraryDisplayMode.Cull, ...settings } as AppSettings,
  });
  useLibraryStore.setState({
    imageList: PHOTOS.map(
      (path) => ({ path, modified: 0, rating: 0, flag: null, tags: null, exif: null, is_raw: false }) as ImageFile,
    ),
    multiSelectedPaths: selected,
    libraryActivePath: active,
  });
  await act(async () => root.render(<Harness />));
};
const press = (code: string, key: string, more: KeyboardEventInit = {}) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, key, bubbles: true, cancelable: true, ...more }));
  });
const ALT_SHIFT = { altKey: true, shiftKey: true };
const hold = async (code: string, key: string, more: KeyboardEventInit = {}) => {
  await press(code, key, more);
  await press(code, key, { ...more, repeat: true });
};
const click = (element: Element) =>
  act(async () => {
    element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
const state = () => useLibraryStore.getState();
const rated = () => Object.fromEntries(Object.entries(state().imageRatings).filter(([, rating]) => rating > 0));
const changed = (pick: (image: ImageFile) => unknown) =>
  state()
    .imageList.filter(pick)
    .map(({ path }) => path);
const panes = () => [...node.querySelectorAll<HTMLElement>('[data-culling-path]')];
const shown = () => panes().map((pane) => pane.dataset.cullingPath);
const marked = () =>
  panes()
    .filter((pane) => pane.querySelector(':scope > .inset-ring-accent'))
    .map((pane) => pane.dataset.cullingPath);

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  HTMLImageElement.prototype.decode = async () => {};
  Element.prototype.scrollTo = vi.fn() as never;
  useUIStore.setState({ ...initial.ui, activeView: 'library' });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
  vi.mocked(invoke).mockReset().mockResolvedValue(undefined);
  useUIStore.setState(initial.ui, true);
  useLibraryStore.setState(initial.library, true);
  useSettingsStore.setState(initial.settings, true);
  useLibraryHistory.setState({ past: [], future: [] });
});

it('star, flag and colour keys change only the marked photo, in one undo step each', async () => {
  await show([A, B, C], B);
  expect(marked()).toEqual([B]);

  await press('Digit4', '4');
  expect(rated()).toEqual({ [B]: 4 });
  await press('KeyP', 'p');
  expect(changed((image) => image.flag === ImageFlag.Pick)).toEqual([B]);
  await act(async () => void executeAppAction('color_label_red'));
  expect(changed((image) => image.label === 'red')).toEqual([B]);

  expect(useLibraryHistory.getState().past).toHaveLength(3);
  await act(async () => void (await undoLibraryChange()));
  await act(async () => void (await undoLibraryChange()));
  await act(async () => void (await undoLibraryChange()));
  expect(rated()).toEqual({});
  expect(changed((image) => image.flag || image.label)).toEqual([]);
  expect(state().multiSelectedPaths).toEqual([A, B, C]);
});

it('keyword keys change the marked photo in Culling and the whole selection in the grid (#1216)', async () => {
  const keywordSets = [{ name: 'Trip', keywords: [['Sea']] }];
  const calls = () =>
    vi
      .mocked(invoke)
      .mock.calls.filter(([command]) => command === 'add_keywords_for_paths')
      .map(([, args]) => args);
  await show([A, B, C], B, { keywordSets });
  await press('Digit1', '!', ALT_SHIFT);
  expect(calls()).toEqual([expect.objectContaining({ paths: [B], keywords: [['Sea']] })]);

  vi.mocked(invoke).mockClear();
  await show([A, C], C, { keywordSets, libraryDisplayMode: LibraryDisplayMode.Grid });
  await press('Digit1', '!', ALT_SHIFT);
  expect(calls()).toEqual([expect.objectContaining({ paths: [A, C], keywords: [['Sea']] })]);
});

it('a held key switches once, and a held arrow goes on (#1216)', async () => {
  await show([A, B, C], B, { keywordSets: [{ name: '', keywords: [['Sea']] }] });
  await hold('KeyP', 'P', ALT_SHIFT);
  expect(changed((image) => image.flag === ImageFlag.Pick)).toEqual([B]);
  await hold('KeyX', 'X', ALT_SHIFT);
  expect(changed((image) => image.flag === ImageFlag.Reject)).toEqual([B]);
  await hold('Digit1', '!', ALT_SHIFT);
  const commands = vi.mocked(invoke).mock.calls.map(([command]) => command);
  expect(commands.filter((command) => command.endsWith('_keywords_for_paths'))).toEqual(['add_keywords_for_paths']);

  // The same stars or label again take them away.
  await hold('Digit4', '4');
  expect(rated()).toEqual({ [B]: 4 });
  await hold('Digit1', '!', { shiftKey: true });
  expect(changed((image) => image.label === 'red')).toEqual([B]);
  // Two quick presses are two.
  await press('Digit1', '!', { shiftKey: true });
  await press('Digit1', '!', { shiftKey: true });
  expect(changed((image) => image.label === 'red')).toEqual([B]);
  await press('Digit1', '!', { shiftKey: true });
  expect(changed((image) => image.label === 'red')).toEqual([]);

  useUIStore.setState({ lightsOutMode: 'off' });
  await press('KeyL', 'l');
  const once = useUIStore.getState().lightsOutMode;
  useUIStore.setState({ lightsOutMode: 'off' });
  await hold('KeyL', 'l');
  expect(useUIStore.getState().lightsOutMode).toBe(once);

  await hold('ArrowRight', 'ArrowRight');
  expect(marked()).toEqual([A]);
});

it('a held star key rates one photo and goes on by one with auto-advance (#1216)', async () => {
  await show([A, B, C], A, { autoAdvanceOnRate: true });
  await hold('Digit3', '3');
  expect(rated()).toEqual({ [A]: 3 });
  expect(marked()).toEqual([B]);
});

it('rates the whole selection in the grid and in the culling results', async () => {
  await show([A, B, C], B, { libraryDisplayMode: LibraryDisplayMode.Grid });
  await press('Digit4', '4');
  expect(rated()).toEqual({ [A]: 4, [B]: 4, [C]: 4 });

  useLibraryStore.setState({ imageRatings: {}, activeAlbumId: reviewViewId('culling') });
  await show([A, B], B, { libraryDisplayMode: LibraryDisplayMode.Cull });
  await press('Digit2', '2');
  expect(rated()).toEqual({ [A]: 2, [B]: 2 });
});

it('marks nothing and moves on through the folder with one photo shown', async () => {
  await show([B], B, { autoAdvanceOnRate: true });
  expect(marked()).toEqual([]);
  await press('Digit3', '3');
  expect(rated()).toEqual({ [B]: 3 });
  expect(state().multiSelectedPaths).toEqual([C]);
  await press('ArrowRight', 'ArrowRight');
  expect(state().multiSelectedPaths).toEqual([D]);
});

it('arrow keys and a click choose another shown photo and keep the comparison', async () => {
  await show([A, C, E], C);
  await press('ArrowRight', 'ArrowRight');
  expect(marked()).toEqual([E]);
  await press('ArrowRight', 'ArrowRight');
  expect(marked()).toEqual([A]);
  await press('ArrowLeft', 'ArrowLeft');
  expect(marked()).toEqual([E]);
  await click(panes()[1]);
  expect(marked()).toEqual([C]);
  expect(state().multiSelectedPaths).toEqual([A, C, E]);
});

it('takes the first shown photo when the active one is not shown', async () => {
  await show([A, B, C, D], D, { cullingSlots: 2 });
  expect(shown()).toEqual([A, B]);
  expect(marked()).toEqual([A]);
  await press('Digit5', '5');
  expect(rated()).toEqual({ [A]: 5 });
  expect(state().libraryActivePath).toBe(A);
});

it('shows a selected photo in place of the active one once it becomes active', async () => {
  await show([A, B, C, D], B, { cullingSlots: 2 });
  await act(async () => useLibraryStore.setState({ libraryActivePath: D }));
  expect(shown()).toEqual([A, D]);
  expect(marked()).toEqual([D]);
});

it('advances to the next shown photo and stays at the last one', async () => {
  await show([A, C], A, { autoAdvanceOnRate: true });
  await press('Digit1', '1');
  expect(marked()).toEqual([C]);
  await press('Digit2', '2');
  expect(marked()).toEqual([C]);
  expect(rated()).toEqual({ [A]: 1, [C]: 2 });
  expect(state().multiSelectedPaths).toEqual([A, C]);
});

it.each([false, true])('keeps comparing the others when a photo leaves the filter (advance: %s)', async (advance) => {
  await show([A, B, C], B, { autoAdvanceOnRate: advance });
  await act(async () => state().setFilterCriteria({ flagStatus: FlagStatus.Unflagged }));
  let saved!: () => void;
  vi.mocked(invoke).mockImplementation((command) =>
    command === 'set_flag_for_paths' ? new Promise((resolve) => (saved = () => resolve(undefined))) : Promise.resolve(),
  );
  await press('KeyX', 'x');
  expect(shown()).toEqual([A, C]);
  // Until it is saved, the keys don't pass to a photo that the user did not choose.
  expect(marked()).toEqual([]);
  await act(async () => void executeAppAction('color_label_red'));
  expect(changed((image) => image.label)).toEqual([B]);
  await act(async () => saved());
  expect(marked()).toEqual([C]);
  expect(state().multiSelectedPaths).toEqual([A, C]);
});
