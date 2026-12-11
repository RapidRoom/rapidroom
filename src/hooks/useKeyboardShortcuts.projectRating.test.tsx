// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useUIStore } from '../store/useUIStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';

const mediaRate = vi.hoisted(() => vi.fn());
vi.mock('../store/videoIntegration', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  projectMediaRating: () => ({ rate: mediaRate, toggleFlag: vi.fn(), setFlag: vi.fn() }),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialUI = useUIStore.getState();
const initialLibrary = useLibraryStore.getState();
const initialSettings = useSettingsStore.getState();
const noop = vi.fn();
let root: Root;
let node: HTMLDivElement;

function Harness() {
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

beforeEach(async () => {
  vi.clearAllMocks();
  useUIStore.setState({ ...initialUI, activeView: 'library' });
  useSettingsStore.setState({ ...initialSettings, osPlatform: 'linux' });
  useLibraryStore.setState({ ...initialLibrary, multiSelectedPaths: [], imageList: [] });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  useUIStore.setState(initialUI, true);
  useLibraryStore.setState(initialLibrary, true);
  useSettingsStore.setState(initialSettings, true);
});

it('routes a star key to the selected project clips, like the flag keys', async () => {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code: 'Digit3', key: '3', bubbles: true, cancelable: true }));
  });
  expect(mediaRate).toHaveBeenCalledWith(3);
  expect(invoke).not.toHaveBeenCalledWith('set_rating_for_paths', expect.anything());
});
