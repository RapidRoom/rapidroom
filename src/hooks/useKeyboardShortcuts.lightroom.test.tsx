// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { debouncedSetHistory } from './useEditorActions';
import { executeAppAction, isAppActionAvailable } from '../utils/appActions';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { useEditorStore } from '../store/useEditorStore';
import { mockCommand } from '../test/tauriMock';
import { Theme, type AppSettings } from '../types/settings';
import type { SelectedImage } from '../types/editor';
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
function Harness() {
  useKeyboardShortcuts(callbacks);
  return null;
}
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
let node: HTMLDivElement;
const editor = useEditorStore.getState(),
  ui = useUIStore.getState(),
  settings = useSettingsStore.getState();
beforeEach(async () => {
  useUIStore.setState({ ...ui, activeView: 'editor', isSettingsOpen: false });
  useEditorStore.setState({
    ...editor,
    compareView: 'off',
    showOriginal: false,
    selectedImage: { path: '/image.raw', isReady: true } as SelectedImage,
  });
  useSettingsStore.setState({
    ...settings,
    osPlatform: 'linux',
    appSettings: { lastRootPath: null, theme: Theme.Dark, lightroomKeymap: true } as AppSettings,
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});
afterEach(async () => {
  debouncedSetHistory.cancel();
  await act(async () => root.unmount());
  node.remove();
  document.querySelector('[role=dialog]')?.remove();
  useEditorStore.setState(editor, true);
  useUIStore.setState(ui, true);
  useSettingsStore.setState(settings, true);
  vi.clearAllMocks();
});
const key = async (code: string) =>
  act(async () => {
    window.dispatchEvent(
      new KeyboardEvent('keydown', { code, key: code.slice(3).toLowerCase(), bubbles: true, cancelable: true }),
    );
  });
it('uses the optional map immediately and toggles Before/After without editing history', async () => {
  const history = useEditorStore.getState().history,
    adjustments = useEditorStore.getState().adjustments;
  await key('KeyY');
  expect(useEditorStore.getState().compareView).toBe('sideBySide');
  expect(useEditorStore.getState().history).toBe(history);
  expect(useEditorStore.getState().adjustments).toBe(adjustments);
  await key('KeyG');
  expect(callbacks.handleBackToLibrary).toHaveBeenCalledOnce();
  await act(async () =>
    useSettingsStore.setState({
      appSettings: { lastRootPath: null, theme: Theme.Dark, lightroomKeymap: false } as AppSettings,
    }),
  );
  await key('KeyY');
  expect(useEditorStore.getState().compareView).toBe('sideBySide');
});
it('honors custom disabling and refuses module/compare shortcuts in native dialogs or fields', async () => {
  await act(async () =>
    useSettingsStore.setState({
      appSettings: {
        lastRootPath: null,
        theme: Theme.Dark,
        lightroomKeymap: true,
        keybinds: { toggle_before_after: [] },
      } as AppSettings,
    }),
  );
  await key('KeyY');
  expect(useEditorStore.getState().compareView).toBe('off');
  const modal = document.createElement('div');
  modal.setAttribute('role', 'dialog');
  document.body.append(modal);
  await key('KeyG');
  expect(callbacks.handleBackToLibrary).not.toHaveBeenCalled();
  modal.remove();
  const field = document.createElement('select');
  node.append(field);
  field.focus();
  await key('KeyG');
  expect(callbacks.handleBackToLibrary).not.toHaveBeenCalled();
});

it('switches from Before/After to existing Reference View without hiding its chooser', async () => {
  await key('KeyY');
  await act(async () =>
    window.dispatchEvent(
      new KeyboardEvent('keydown', { code: 'KeyR', key: 'R', shiftKey: true, bubbles: true, cancelable: true }),
    ),
  );
  expect(useEditorStore.getState().referenceView.mode).toBe('side-by-side');
  expect(useEditorStore.getState().referenceView.isChooserOpen).toBe(true);
});

it('reviewer: custom Before/After wins over a conflicting optional default', async () => {
  await act(async () =>
    useSettingsStore.setState({
      appSettings: {
        lastRootPath: null,
        theme: Theme.Dark,
        lightroomKeymap: true,
        keybinds: { toggle_before_after: ['KeyR'] },
      } as AppSettings,
    }),
  );
  await key('KeyR');
  expect(useEditorStore.getState().compareView).toBe('sideBySide');
});

it('shares guarded module, comparison and clipping actions with the command palette', async () => {
  const history = useEditorStore.getState().history;
  await act(async () => {
    expect(executeAppAction('toggle_before_after')).toBe(true);
  });
  expect(useEditorStore.getState().compareView).toBe('sideBySide');
  expect(useEditorStore.getState().history).toBe(history);
  await act(async () => {
    expect(executeAppAction('open_library')).toBe(true);
  });
  expect(callbacks.handleBackToLibrary).toHaveBeenCalledOnce();
  await act(async () => {
    expect(executeAppAction('open_develop')).toBe(true);
  });
  const clipping = useEditorStore.getState().adjustments.showClipping;
  await act(async () => {
    expect(executeAppAction('toggle_clipping')).toBe(true);
  });
  expect(useEditorStore.getState().adjustments.showClipping).toBe(!clipping);
  await act(async () => useUIStore.setState({ activeView: 'library' }));
  expect(isAppActionAvailable('toggle_before_after')).toBe(false);
  expect(executeAppAction('toggle_clipping')).toBe(false);
});

it('shares reset with the palette and preserves one Undo', async () => {
  mockCommand('get_default_adjustments', () => ({ adjustments: {}, camera: null, source: 'factory' }));
  mockCommand('get_default_raw_lens_adjustments', () => ({}));
  useEditorStore.getState().resetHistory({ ...useEditorStore.getState().adjustments, exposure: 1 });
  await act(async () => {
    expect(executeAppAction('reset_adjustments')).toBe(true);
  });
  expect(useEditorStore.getState().adjustments.exposure).toBe(0);
  expect(useEditorStore.getState().history).toHaveLength(2);
  await act(async () => useEditorStore.getState().undo());
  expect(useEditorStore.getState().adjustments.exposure).toBe(1);
});
