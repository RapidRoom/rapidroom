// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { executeAppAction } from '../utils/appActions';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { type SelectedImage } from '../types/editor';
import { type ImageFile } from '../types/library';
import { LibraryViewMode, Theme } from '../types/settings';
const zoom = vi.fn((percent: number) => useEditorStore.setState({ zoom: percent / 0.2 }));
const callbacks = {
  sortedImageList: [] as ImageFile[],
  handleBackToLibrary: vi.fn(),
  handleDeleteSelected: vi.fn(),
  handleDeleteRejected: vi.fn(),
  handleGoHome: vi.fn(),
  handleImageSelect: vi.fn(),
  handlePasteFiles: vi.fn(),
  handleZoomChange: zoom,
};
function Harness() {
  useKeyboardShortcuts(callbacks);
  return null;
}
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let node: HTMLDivElement, root: Root;
const editor = useEditorStore.getState(),
  ui = useUIStore.getState(),
  library = useLibraryStore.getState(),
  settings = useSettingsStore.getState();
beforeEach(async () => {
  vi.stubGlobal('devicePixelRatio', 1);
  useUIStore.setState({ ...ui, activeView: 'editor', isSettingsOpen: false });
  useSettingsStore.setState({ ...settings, osPlatform: 'linux' });
  useLibraryStore.setState(library, true);
  useEditorStore.setState({
    ...editor,
    selectedImage: { path: '/test.raw', isReady: true, width: 1000, height: 500 } as SelectedImage,
    zoom: 5,
    baseRenderSize: {
      width: 200,
      height: 100,
      renderScale: 0.2,
      containerWidth: 200,
      containerHeight: 100,
      offsetX: 0,
      offsetY: 0,
    },
    originalSize: { width: 1000, height: 500 },
    displaySize: { width: 1000, height: 500 },
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
  zoom.mockClear();
  useEditorStore.setState(editor, true);
  useUIStore.setState(ui, true);
  useLibraryStore.setState(library, true);
  useSettingsStore.setState(settings, true);
  callbacks.sortedImageList = [];
  vi.mocked(callbacks.handleImageSelect).mockClear();
});
it('shares fixed zoom stops and the cap with palette actions despite a stale display readout', async () => {
  await act(async () => {
    for (let n = 0; n < 5; n++) expect(executeAppAction('zoom_in_step')).toBe(true);
  });
  expect(zoom.mock.calls.map(([value]) => value)).toEqual([1.5, 2, 3, 4, 4]);
  expect(useEditorStore.getState().displaySize).toEqual({ width: 1000, height: 500 });
  await act(async () => {
    executeAppAction('zoom_out_step');
  });
  expect(zoom).toHaveBeenLastCalledWith(3);
});
it('keeps the shared zoom action unavailable outside an active editor photo', async () => {
  await act(async () => useUIStore.setState({ activeView: 'library' }));
  expect(executeAppAction('zoom_in_step')).toBe(false);
  expect(zoom).not.toHaveBeenCalled();
});

it('keeps arrow navigation within the active folder in Recursive view', async () => {
  const paths = [
    '/photos/FOLDER123/IMAGE1.jpg',
    '/photos/FOLDER123/IMAGE2.jpg',
    '/photos/FOLDER456/IMAGE3.jpg',
    '/photos/FOLDER456/IMAGE4.jpg',
    '/photos/FOLDER123/IMAGE47.jpg',
  ];
  callbacks.sortedImageList = paths.map((path) => ({ path }) as ImageFile);
  await act(async () => {
    root.render(<Harness />);
    useUIStore.setState({ ...ui, activeView: 'library', isSettingsOpen: false });
    useSettingsStore.setState({
      ...settings,
      osPlatform: 'linux',
      appSettings: {
        ...(settings.appSettings ?? { lastRootPath: null, theme: Theme.Dark }),
        libraryViewMode: LibraryViewMode.Recursive,
      },
    });
    useLibraryStore.setState({
      ...library,
      libraryActivePath: '/photos/FOLDER123/IMAGE2.jpg',
      multiSelectedPaths: ['/photos/FOLDER123/IMAGE2.jpg'],
    });
  });
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code: 'ArrowRight', bubbles: true }));
  });

  expect(useLibraryStore.getState().libraryActivePath).toBe('/photos/FOLDER123/IMAGE47.jpg');
  expect(callbacks.handleImageSelect).toHaveBeenCalledWith('/photos/FOLDER123/IMAGE47.jpg', false);
});

it('preserves global arrow navigation outside Recursive view', async () => {
  callbacks.sortedImageList = [
    '/photos/FOLDER123/IMAGE1.jpg',
    '/photos/FOLDER123/IMAGE2.jpg',
    '/photos/FOLDER456/IMAGE3.jpg',
  ].map((path) => ({ path }) as ImageFile);
  await act(async () => {
    root.render(<Harness />);
    useUIStore.setState({ ...ui, activeView: 'library', isSettingsOpen: false });
    useSettingsStore.setState({
      ...settings,
      osPlatform: 'linux',
      appSettings: {
        ...(settings.appSettings ?? { lastRootPath: null, theme: Theme.Dark }),
        libraryViewMode: LibraryViewMode.Flat,
      },
    });
    useLibraryStore.setState({
      ...library,
      libraryActivePath: '/photos/FOLDER123/IMAGE2.jpg',
      multiSelectedPaths: ['/photos/FOLDER123/IMAGE2.jpg'],
    });
  });
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code: 'ArrowRight', bubbles: true }));
  });

  expect(useLibraryStore.getState().libraryActivePath).toBe('/photos/FOLDER456/IMAGE3.jpg');
  expect(callbacks.handleImageSelect).toHaveBeenCalledWith('/photos/FOLDER456/IMAGE3.jpg', false);
});

it('advances rapid editor arrows from the pending photo while the displayed photo is still loading', async () => {
  const paths = ['/A.ARW', '/B.ARW', '/C.ARW', '/D.ARW'];
  callbacks.sortedImageList = paths.map((path) => ({ path }) as ImageFile);
  callbacks.handleImageSelect.mockImplementation((path: string) => {
    // The real navigation hook publishes this intent before its asynchronous cache check.
    useLibraryStore.getState().setLibrary({ libraryActivePath: path });
  });
  try {
    await act(async () => {
      useEditorStore
        .getState()
        .setEditor({ selectedImage: { ...useEditorStore.getState().selectedImage!, path: paths[0] } });
      useLibraryStore.getState().setLibrary({ libraryActivePath: paths[1] });
      root.render(<Harness />);
    });
    await act(async () => {
      for (const code of ['ArrowRight', 'ArrowRight', 'ArrowLeft']) {
        window.dispatchEvent(new KeyboardEvent('keydown', { code, key: code, bubbles: true }));
      }
    });
    expect(callbacks.handleImageSelect.mock.calls.map(([path]) => path)).toEqual([paths[2], paths[3], paths[2]]);
    expect(useEditorStore.getState().selectedImage?.path).toBe(paths[0]);
  } finally {
    callbacks.handleImageSelect.mockReset();
  }
});

it('opens Instagram through the rebindable action while respecting text and modal focus', async () => {
  const key = () =>
    window.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'i',
        code: 'KeyI',
        ctrlKey: true,
        altKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
  const input = document.createElement('input');
  node.append(input);
  input.focus();
  await act(async () => {
    key();
  });
  expect(useUIStore.getState().instagramExportRequest).toBeNull();
  input.blur();
  await act(async () => {
    useUIStore.setState({ confirmModalState: { ...ui.confirmModalState, isOpen: true } });
    key();
  });
  expect(useUIStore.getState().instagramExportRequest).toBeNull();
  await act(async () => {
    useUIStore.setState({ confirmModalState: { ...ui.confirmModalState, isOpen: false } });
    key();
  });
  expect(useUIStore.getState().instagramExportRequest).not.toBeNull();
  await act(async () => {
    useUIStore.setState({ instagramExportRequest: null });
    useSettingsStore.setState({
      appSettings: {
        ...(settings.appSettings ?? { lastRootPath: null, theme: Theme.Dark }),
        keybinds: { export_instagram: ['ctrl', 'shift', 'KeyJ'] },
      },
    });
  });
  await act(async () => {
    key();
  });
  expect(useUIStore.getState().instagramExportRequest).toBeNull();
  await act(async () => {
    window.dispatchEvent(
      new KeyboardEvent('keydown', {
        key: 'J',
        code: 'KeyJ',
        ctrlKey: true,
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
  });
  expect(useUIStore.getState().instagramExportRequest).not.toBeNull();
});

it.each([
  {
    name: 'next',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW', '/C.ARW'],
    active: '/A.ARW',
    selected: '/A.ARW',
    expected: '/B.ARW',
  },
  {
    name: 'previous wraps',
    code: 'ArrowLeft',
    paths: ['/A.ARW?vc=first', '/B.ARW', '/C.ARW'],
    active: '/A.ARW',
    selected: '/A.ARW',
    expected: '/C.ARW',
  },
  {
    name: 'selected original without pending path',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW'],
    active: null,
    selected: '/A.ARW',
    expected: '/B.ARW',
  },
  {
    name: 'pending original before stale displayed photo',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW', '/C.ARW'],
    active: '/A.ARW',
    selected: '/C.ARW',
    expected: '/B.ARW',
  },
  {
    name: 'exact original before its virtual copy',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/A.ARW', '/B.ARW'],
    active: '/A.ARW',
    selected: '/A.ARW',
    expected: '/B.ARW',
  },
  {
    name: 'exact virtual copy before another representation',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW', '/A.ARW?vc=second', '/C.ARW'],
    active: '/A.ARW?vc=second',
    selected: '/A.ARW?vc=second',
    expected: '/C.ARW',
  },
  {
    name: 'first visible representation of an original',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW', '/A.ARW?vc=second'],
    active: '/A.ARW',
    selected: '/A.ARW',
    expected: '/B.ARW',
  },
  {
    name: 'a photo that is not shown steps to the first one',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW'],
    active: '/AA.ARW',
    selected: '/AA.ARW',
    expected: '/A.ARW?vc=first',
  },
  {
    name: 'a missing virtual copy steps to the first photo',
    code: 'ArrowRight',
    paths: ['/A.ARW?vc=first', '/B.ARW'],
    active: '/A.ARW?vc=missing',
    selected: '/A.ARW?vc=missing',
    expected: '/A.ARW?vc=first',
  },
  {
    name: 'empty filmstrip remains unavailable',
    code: 'ArrowRight',
    paths: [],
    active: '/A.ARW',
    selected: '/A.ARW',
    expected: null,
  },
])('navigates an externally reopened original: $name', async ({ code, paths, active, selected, expected }) => {
  callbacks.sortedImageList = paths.map((path) => ({ path }) as ImageFile);
  await act(async () => {
    useEditorStore
      .getState()
      .setEditor({ selectedImage: { ...useEditorStore.getState().selectedImage!, path: selected } });
    useLibraryStore.getState().setLibrary({
      libraryActivePath: active,
      currentFolderPath: '/existing-album',
      activeAlbumId: 'album',
      multiSelectedPaths: [selected],
    });
    root.render(<Harness />);
  });
  const originalEditor = useEditorStore.getState();
  const originalLibrary = useLibraryStore.getState();
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, key: code, bubbles: true }));
  });
  if (expected) expect(callbacks.handleImageSelect).toHaveBeenCalledExactlyOnceWith(expected, true);
  else expect(callbacks.handleImageSelect).not.toHaveBeenCalled();
  expect(useEditorStore.getState()).toBe(originalEditor);
  expect(useLibraryStore.getState()).toBe(originalLibrary);
  expect(callbacks.sortedImageList.map(({ path }) => path)).toEqual(paths);
});
it('rotate shortcuts wait until the open photo has loaded', async () => {
  useEditorStore.setState({
    selectedImage: { path: '/next.raw', isReady: false, width: 0, height: 0 } as SelectedImage,
  });
  await act(async () => {
    expect(executeAppAction('rotate_right')).toBe(false);
    expect(executeAppAction('rotate_left')).toBe(false);
  });
  expect(useEditorStore.getState().adjustments.orientationSteps ?? 0).toBe(0);

  useEditorStore.setState({
    selectedImage: { path: '/next.raw', isReady: true, width: 1000, height: 500 } as SelectedImage,
  });
  await act(async () => {
    expect(executeAppAction('rotate_right')).toBe(true);
  });
  expect(useEditorStore.getState().adjustments.orientationSteps).toBe(1);
});
