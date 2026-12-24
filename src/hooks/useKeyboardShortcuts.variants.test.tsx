// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { Panel } from '../types/ui';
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
  vi.mocked(callbacks.handleImageSelect).mockClear();
});

const image = (path: string, is_raw: boolean, group_id: string | null) => ({ path, is_raw, group_id }) as ImageFile;
const press = (code: string) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, bubbles: true }));
  });

it('O opens the next file of the same shot in the editor', async () => {
  useLibraryStore.setState({
    ...library,
    imageList: [image('/test.raw', true, '/test'), image('/test.jpg', false, '/test')],
  });
  await press('KeyO');
  expect(callbacks.handleImageSelect).toHaveBeenCalledWith('/test.jpg', true);
});

it('O does nothing for a photo with no other file, or in the library', async () => {
  useLibraryStore.setState({ ...library, imageList: [image('/test.raw', true, null)] });
  await press('KeyO');
  useLibraryStore.setState({
    ...library,
    imageList: [image('/test.raw', true, '/test'), image('/test.jpg', false, '/test')],
  });
  await act(async () => useUIStore.setState({ activeView: 'library' }));
  await press('KeyO');
  expect(callbacks.handleImageSelect).not.toHaveBeenCalled();
});

it('O leaves the photo alone while the crop panel is open (O cycles its overlay there)', async () => {
  useLibraryStore.setState({
    ...library,
    imageList: [image('/test.raw', true, '/test'), image('/test.jpg', false, '/test')],
  });
  await act(async () => useUIStore.setState({ activePanel: Panel.Crop }));
  await press('KeyO');
  expect(callbacks.handleImageSelect).not.toHaveBeenCalled();
});

it('O shows or hides the mask overlay while the masks panel is open, and leaves the photo alone', async () => {
  useLibraryStore.setState({
    ...library,
    imageList: [image('/test.raw', true, '/test'), image('/test.jpg', false, '/test')],
  });
  await act(async () => useUIStore.setState({ activePanel: Panel.Masks }));
  await press('KeyO');
  expect(useEditorStore.getState().isMaskOverlayHidden).toBe(true);
  await press('KeyO');
  expect(useEditorStore.getState().isMaskOverlayHidden).toBe(false);
  expect(callbacks.handleImageSelect).not.toHaveBeenCalled();
});
