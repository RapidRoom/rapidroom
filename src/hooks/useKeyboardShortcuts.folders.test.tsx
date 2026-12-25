// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { type SelectedImage } from '../types/editor';
import { type ImageFile } from '../types/library';
const zoom = vi.fn();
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
  useEditorStore.setState(editor, true);
  useUIStore.setState(ui, true);
  useLibraryStore.setState(library, true);
  useSettingsStore.setState(settings, true);
  callbacks.sortedImageList = [];
  vi.mocked(callbacks.handleImageSelect).mockClear();
});

const press = (code: string) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, bubbles: true }));
  });

const paths = ['/lib/a/1.jpg', '/lib/a/2.jpg', '/lib/b/1.jpg', '/lib/b/2.jpg'];

it('Page Down and Page Up open the first photo of the next and previous folder in the editor', async () => {
  callbacks.sortedImageList = paths.map((path) => ({ path }) as ImageFile);
  await act(async () => root.render(<Harness />));
  useEditorStore.setState({ selectedImage: { path: '/lib/a/2.jpg', isReady: true } as SelectedImage });
  await press('PageDown');
  expect(callbacks.handleImageSelect).toHaveBeenLastCalledWith('/lib/b/1.jpg', true);
  useEditorStore.setState({ selectedImage: { path: '/lib/b/2.jpg', isReady: true } as SelectedImage });
  await press('PageUp');
  expect(callbacks.handleImageSelect).toHaveBeenLastCalledWith('/lib/a/1.jpg', true);
});

it('does nothing in the library view', async () => {
  callbacks.sortedImageList = paths.map((path) => ({ path }) as ImageFile);
  await act(async () => root.render(<Harness />));
  await act(async () => useUIStore.setState({ activeView: 'library' }));
  await press('PageDown');
  expect(callbacks.handleImageSelect).not.toHaveBeenCalled();
});

it('Up and Down in the library grid move to the photo above or below', async () => {
  const images = ['1', '2', '3', '4', '5'].map((name) => ({ path: `/lib/${name}.jpg` }) as ImageFile);
  callbacks.sortedImageList = images;
  await act(async () => root.render(<Harness />));
  await act(async () => useUIStore.setState({ activeView: 'library' }));
  useLibraryStore.setState({
    libraryActivePath: '/lib/2.jpg',
    libraryGridLayout: {
      rows: [
        { type: 'header' },
        { type: 'images', images: images.slice(0, 3) },
        { type: 'images', images: images.slice(3) },
      ],
      itemWidth: 200,
      gap: 12,
    },
  });
  await press('ArrowDown');
  expect(callbacks.handleImageSelect).toHaveBeenLastCalledWith('/lib/5.jpg', false);
  await press('ArrowUp');
  expect(callbacks.handleImageSelect).toHaveBeenLastCalledWith('/lib/2.jpg', false);
});
