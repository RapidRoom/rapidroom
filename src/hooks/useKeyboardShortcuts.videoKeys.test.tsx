// @vitest-environment jsdom
import { act, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import Editor from '../components/panel/Editor';
import CropPanel from '../components/panel/right/CropPanel';
import CommandPalette from '../components/ui/CommandPalette';
import { useEditorStore } from '../store/useEditorStore';
import { usePresetCatalog } from '../store/usePresetCatalog';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { useVideoStore } from '../store/useVideoStore';
import type { SelectedImage } from '../types/editor';
import { Theme, type AppSettings } from '../types/settings';
import { Panel } from '../types/ui';
import { createProject, settingsFor } from '../utils/video/model';

const video = vi.hoisted(() => ({ split: vi.fn(), splitAll: vi.fn(), select: vi.fn(), mark: vi.fn(() => true) }));
vi.mock('../store/useVideoStore', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  splitAtPlayhead: video.split,
  selectItems: video.select,
}));
vi.mock('../store/videoEditing', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  splitAllAtPlayhead: video.splitAll,
}));
vi.mock('../components/video/mediaPool/media', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  markSkimmedMedia: video.mark,
}));
vi.mock('../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../components/panel/editor/ImageCanvas', () => ({ default: () => null }));
vi.mock('../components/panel/editor/EditorToolbar', () => ({ default: () => null }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn().mockResolvedValue({}),
  convertFileSrc: (path: string) => path,
}));
vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
  Trans: () => null,
}));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const stores = [useEditorStore, useUIStore, useSettingsStore, useVideoStore] as const;
const initial = stores.map((store) => store.getState());
const noop = vi.fn();
let roots: Array<{ root: Root; node: HTMLDivElement }> = [];

function Shortcuts() {
  useKeyboardShortcuts({
    sortedImageList: [],
    handleBackToLibrary: noop,
    handleDeleteSelected: noop,
    handleDeleteRejected: noop,
    handleGoHome: noop,
    handleImageSelect: noop,
    handlePasteFiles: noop,
    handleZoomChange: noop,
  });
  return null;
}

const mount = async (element: React.ReactNode) => {
  const node = document.createElement('div');
  document.body.append(node);
  const root = createRoot(node);
  roots.push({ root, node });
  await act(async () => root.render(element));
  return node;
};

// The other listeners are mounted first: then they get a key before the shortcuts do.
const start = async (panel: Panel, ownKeys?: Record<string, string[]>) => {
  useUIStore.setState({ activeView: 'editor', activePanel: panel });
  useSettingsStore.setState({
    osPlatform: 'linux',
    appSettings: { theme: Theme.Dark, lastRootPath: null, useWgpuRenderer: false, keybinds: ownKeys } as AppSettings,
  });
  await mount(
    <Editor
      onBackToLibrary={() => {}}
      onContextMenu={() => {}}
      transformWrapperRef={createRef()}
      wgpuBackgroundRef={createRef()}
    />,
  );
  if (panel === Panel.Crop) await mount(<CropPanel />);
  const palette = await mount(<CommandPalette />);
  await mount(<Shortcuts />);
  return { paletteOpen: () => palette.querySelector('input') !== null };
};

const openProject = () => {
  const project = createProject('trip', settingsFor(undefined));
  project.videoTracks[0].items.push({ id: 'clip', start: 0, duration: 1_000_000 } as never);
  useVideoStore.setState({ project, playhead: 0, session: { kind: 'project', path: '/p/trip.rrproj', draft: false } });
};

const press = (code: string, init: KeyboardEventInit = {}, target: EventTarget = document.body) =>
  act(async () => {
    const letter = code.slice(-1);
    const key = init.shiftKey ? letter : letter.toLowerCase();
    target.dispatchEvent(new KeyboardEvent('keydown', { code, key, bubbles: true, cancelable: true, ...init }));
  });

beforeEach(() => {
  vi.clearAllMocks();
  usePresetCatalog.setState({ presets: [], loaded: true, isLoading: false });
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  useEditorStore.setState({
    selectedImage: {
      path: '/photos/A.ARW',
      isReady: true,
      loadGeneration: 1,
      width: 1000,
      height: 800,
      isRaw: true,
      exif: {},
      thumbnailUrl: '',
    } as SelectedImage,
  });
});

afterEach(async () => {
  for (const { root, node } of roots) {
    await act(async () => root.unmount());
    node.remove();
  }
  roots = [];
  stores.forEach((store, index) => (store.setState as (state: unknown, replace: true) => void)(initial[index], true));
  vi.unstubAllGlobals();
});

it('leaves Ctrl+K and Ctrl+Shift+K to the split keys of a video project', async () => {
  openProject();
  const { paletteOpen } = await start(Panel.Inspector);
  await press('KeyK', { ctrlKey: true });
  await press('KeyK', { ctrlKey: true, shiftKey: true });
  expect(video.split).toHaveBeenCalledTimes(1);
  expect(video.splitAll).toHaveBeenCalledTimes(1);
  expect(paletteOpen()).toBe(false);
});

it('does not open the palette from a field of a video project either', async () => {
  openProject();
  const { paletteOpen } = await start(Panel.Inspector);
  const field = document.body.appendChild(document.createElement('textarea'));
  await press('KeyK', { ctrlKey: true }, field);
  field.remove();
  expect(paletteOpen()).toBe(false);
  expect(video.split).not.toHaveBeenCalled();
});

it('gives Ctrl+K back to the palette when the split key was changed', async () => {
  openProject();
  const { paletteOpen } = await start(Panel.Inspector, { video_split: ['ctrl', 'KeyM'] });
  await press('KeyK', { ctrlKey: true });
  expect(paletteOpen()).toBe(true);
  expect(video.split).not.toHaveBeenCalled();
});

it('opens the palette on Ctrl+K for a photo, never on Ctrl+Shift+K', async () => {
  const { paletteOpen } = await start(Panel.Adjustments);
  await press('KeyK', { ctrlKey: true, shiftKey: true });
  expect(paletteOpen()).toBe(false);
  await press('KeyK', { ctrlKey: true });
  expect(paletteOpen()).toBe(true);
});

it('selects the clip with C in a video project and does not start the comparison', async () => {
  openProject();
  await start(Panel.Inspector);
  await press('KeyC');
  expect(video.select).toHaveBeenCalledWith(['clip'], false);
  expect(useEditorStore.getState().showOriginal).toBe(false);
  expect(useEditorStore.getState().compareView).toBe('off');
});

it('sets the out point with O while the crop tool of a video project is open', async () => {
  openProject();
  await start(Panel.Crop);
  const overlay = useEditorStore.getState().overlayMode;
  await press('KeyO');
  expect(video.mark).toHaveBeenCalledWith('end');
  expect(useEditorStore.getState().overlayMode).toBe(overlay);
});

it('keeps C and O for comparing and the crop overlay of a photo', async () => {
  await start(Panel.Crop);
  const overlay = useEditorStore.getState().overlayMode;
  await press('KeyO');
  expect(useEditorStore.getState().overlayMode).not.toBe(overlay);
  await press('KeyC');
  const { showOriginal, compareView } = useEditorStore.getState();
  expect(showOriginal || compareView !== 'off').toBe(true);
});
