// @vitest-environment jsdom
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { debouncedSetHistory } from './useEditorActions';
import { useEditorStore } from '../store/useEditorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { Panel } from '../types/ui';
import { Theme, type AppSettings } from '../types/settings';
import { KEYBIND_DEFINITIONS, getDefaultCombo } from '../utils/keyboardUtils';
import { RapidRoomPresetFilters } from '../components/rapidroom/presets/RapidRoomPresetParts';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (k: string) => k }) }));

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
  const activeLeft = useUIStore((s) => s.activePanels.leftTop);
  const [query, setQuery] = React.useState('warm');
  return (
    <div>
      {activeLeft === Panel.Presets && (
        <details>
          <summary aria-label="presets" />
          <RapidRoomPresetFilters
            query={query}
            onQueryChange={setQuery}
            compatibleOnly={false}
            onCompatibleOnlyChange={() => {}}
          />
        </details>
      )}
    </div>
  );
}

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let node: HTMLDivElement;
const initialEditor = useEditorStore.getState();
const initialUI = useUIStore.getState();
const initialSettings = useSettingsStore.getState();

beforeEach(async () => {
  useUIStore.setState({
    ...initialUI,
    activeView: 'editor',
    isFullScreen: false,
    isSettingsOpen: false,
    uiVisibility: { ...initialUI.uiVisibility, leftPanel: false },
    activePanels: { ...initialUI.activePanels, leftTop: Panel.FolderTree },
    presetSearchFocusRequest: 0,
  });
  useSettingsStore.setState({
    ...initialSettings,
    osPlatform: 'linux',
    appSettings: { lastRootPath: null, theme: Theme.Dark } as AppSettings,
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
  useEditorStore.setState(initialEditor, true);
  useUIStore.setState(initialUI, true);
  useSettingsStore.setState(initialSettings, true);
  vi.clearAllMocks();
});

describe('focus_preset_search shortcut', () => {
  it('is registered in KEYBIND_DEFINITIONS under panels with Ctrl+Shift+P', () => {
    const def = KEYBIND_DEFINITIONS.find((entry) => entry.action === 'focus_preset_search');
    expect(def).toBeDefined();
    expect(def?.section).toBe('panels');
    expect(getDefaultCombo(def!, 'linux')).toEqual(['ctrl', 'shift', 'KeyP']);
  });

  it('opens the Presets panel, expands collapsed details, and focuses the search input', async () => {
    expect(node.querySelector('input[aria-label="editor.presets.search"]')).toBeNull();

    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          code: 'KeyP',
          key: 'P',
          ctrlKey: true,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });

    expect(useUIStore.getState().activePanels.leftTop).toBe(Panel.Presets);
    expect(useUIStore.getState().uiVisibility.leftPanel).toBe(true);
    expect(useUIStore.getState().presetSearchFocusRequest).toBe(0);

    const input = node.querySelector('input[aria-label="editor.presets.search"]') as HTMLInputElement;
    expect(input).not.toBeNull();
    expect(input.closest('details')?.open).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe('warm'.length);
    expect(input.getAttribute('data-shortcut')).toBe('Ctrl+Shift+P');
    expect(input.getAttribute('aria-keyshortcuts')).toBe('Control+Shift+P');

    // Escape clears a non-empty query first, then blurs on a second Escape without leaving editor.
    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true }),
      );
    });
    expect(input.value).toBe('');
    expect(document.activeElement).toBe(input);
    expect(callbacks.handleBackToLibrary).not.toHaveBeenCalled();

    await act(async () => {
      input.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).not.toBe(input);
    expect(callbacks.handleBackToLibrary).not.toHaveBeenCalled();
  });

  it('works with layout-relocated P key and macOS Cmd+Shift+P, and ignores fullscreen or text fields', async () => {
    // Blocked while in fullscreen.
    useUIStore.setState({ isFullScreen: true });
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          code: 'KeyP',
          key: 'P',
          ctrlKey: true,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    expect(useUIStore.getState().activePanels.leftTop).toBe(Panel.FolderTree);

    // Blocked while typing in another text input.
    useUIStore.setState({ isFullScreen: false });
    const otherInput = document.createElement('input');
    node.append(otherInput);
    otherInput.focus();
    await act(async () => {
      otherInput.dispatchEvent(
        new KeyboardEvent('keydown', {
          code: 'KeyP',
          key: 'P',
          ctrlKey: true,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    expect(useUIStore.getState().activePanels.leftTop).toBe(Panel.FolderTree);
    otherInput.remove();

    // Layout-relocated P (different physical code, key 'P') + Cmd on macOS.
    useSettingsStore.setState({ osPlatform: 'macos' });
    await act(async () => {
      window.dispatchEvent(
        new KeyboardEvent('keydown', {
          code: 'KeyR',
          key: 'P',
          metaKey: true,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    const input = node.querySelector('input[aria-label="editor.presets.search"]') as HTMLInputElement;
    expect(document.activeElement).toBe(input);
    expect(input.getAttribute('data-shortcut')).toBe('⇧⌘P');
  });

  it('drops a focus request that no search box consumed, so opening the panel later does not grab focus', async () => {
    vi.useFakeTimers();
    try {
      useUIStore.getState().requestPresetSearchFocus();
      expect(useUIStore.getState().presetSearchFocusRequest).toBe(1);
      vi.advanceTimersByTime(1000);
      expect(useUIStore.getState().presetSearchFocusRequest).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});
