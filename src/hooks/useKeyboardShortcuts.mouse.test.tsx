// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { useEditorStore } from '../store/useEditorStore';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { Theme, type AppSettings } from '../types/settings';
import type { SelectedImage } from '../types/editor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const [BACK, FORWARD] = [3, 4];
const callbacks = {
  sortedImageList: [],
  handleBackToLibrary: vi.fn(),
  handleDeleteSelected: vi.fn(),
  handleDeleteRejected: vi.fn(),
  handleGoHome: vi.fn(),
  handleImageSelect: vi.fn(),
  handlePasteFiles: vi.fn(),
  handleZoomChange: vi.fn(),
};
const initial = [useEditorStore, useUIStore, useSettingsStore].map((store) => {
  const state = store.getState();
  return () => (store.setState as (state: unknown, replace: true) => void)(state, true);
});
let root: Root;
let node: HTMLDivElement;

function Harness() {
  useKeyboardShortcuts(callbacks);
  return <input />;
}

const settings = (values: Partial<AppSettings>) =>
  act(async () =>
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark, ...values } as AppSettings }),
  );
const press = async (button: number, target: EventTarget = document.body) => {
  const event = new MouseEvent('mousedown', { button, bubbles: true, cancelable: true });
  await act(async () => void target.dispatchEvent(event));
  return event.defaultPrevented;
};

beforeEach(async () => {
  useUIStore.setState({ activeView: 'editor', isSettingsOpen: false });
  useEditorStore.setState({ selectedImage: { path: '/image.raw', isReady: true } as SelectedImage });
  useSettingsStore.setState({ osPlatform: 'linux' });
  await settings({});
  node = document.body.appendChild(document.createElement('div'));
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  initial.forEach((reset) => reset());
  vi.clearAllMocks();
});

it('the back button leaves the Editor, with the Lightroom keys as well', async () => {
  expect(await press(BACK)).toBe(true);
  await settings({ lightroomKeymap: true });
  await press(BACK);
  expect(callbacks.handleBackToLibrary).toHaveBeenCalledTimes(2);
  expect(await press(FORWARD)).toBe(false);
  await press(0);
  expect(callbacks.handleBackToLibrary).toHaveBeenCalledTimes(2);
});

it('does nothing while a text is typed or a window is open', async () => {
  node.querySelector('input')!.focus();
  await press(BACK);
  node.querySelector('input')!.blur();
  useUIStore.setState({ openModals: 1 });
  await press(BACK);
  expect(callbacks.handleBackToLibrary).not.toHaveBeenCalled();
});

it('undoes an edit with the button chosen for it', async () => {
  await settings({ keybinds: { undo: ['MouseForward'] } });
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, '/image.raw');
  const edited = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
  useEditorStore.getState().pushHistory(edited);
  useEditorStore.getState().setEditor({ adjustments: edited });
  expect(await press(FORWARD)).toBe(true);
  expect(useEditorStore.getState()).toMatchObject({ historyIndex: 0, adjustments: { exposure: 0 } });
});
