// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from '../useKeyboardShortcuts';
import { useSpotsView } from './useSpotsView';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { Panel } from '../../types/ui';
import type { SelectedImage } from '../../types/editor';
import type { AppSettings } from '../../types/settings';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialEditor = useEditorStore.getState();
const initialUi = useUIStore.getState();
const initialSettings = useSettingsStore.getState();
let node: HTMLDivElement;
let root: Root;
let shown: number | null;

function Harness() {
  shown = useSpotsView();
  useKeyboardShortcuts({
    sortedImageList: [],
    handleBackToLibrary: vi.fn(),
    handleDeleteSelected: vi.fn(),
    handleDeleteRejected: vi.fn(),
    handleGoHome: vi.fn(),
    handleImageSelect: vi.fn(),
    handlePasteFiles: vi.fn(),
    handleZoomChange: vi.fn(),
  });
  return null;
}

const photo = (path: string) => ({ path, isReady: true, width: 1000, height: 500 }) as SelectedImage;
const openPhoto = (path: string) => act(async () => useEditorStore.setState({ selectedImage: photo(path) }));
const openPanel = (panel: Panel | null) => act(async () => useUIStore.setState({ activePanel: panel }));
const pressA = () =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', bubbles: true, cancelable: true }));
  });

beforeEach(async () => {
  useEditorStore.setState(initialEditor, true);
  useEditorStore.getState().resetHistory(structuredClone(INITIAL_ADJUSTMENTS));
  useEditorStore.setState({ selectedImage: photo('/a.raw') });
  useUIStore.setState({ ...initialUi, activeView: 'editor', isSettingsOpen: false, activePanel: Panel.Ai });
  useSettingsStore.setState({
    ...initialSettings,
    osPlatform: 'linux',
    appSettings: {} as AppSettings,
    handleSettingsChange: vi.fn(),
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  useEditorStore.setState(initialEditor, true);
  useUIStore.setState(initialUi, true);
  useSettingsStore.setState(initialSettings, true);
});

it('A switches the view in the Inpainting panel and keeps its other meaning elsewhere', async () => {
  const { adjustments, historyIndex, isWaveformVisible } = useEditorStore.getState();
  await pressA();
  expect(shown).toBe(50);
  await pressA();
  expect(shown).toBeNull();
  expect(useEditorStore.getState().isWaveformVisible).toBe(isWaveformVisible);

  await openPanel(Panel.Adjustments);
  await pressA();
  expect(shown).toBeNull();
  expect(useEditorStore.getState().isWaveformVisible).toBe(!isWaveformVisible);
  expect(useEditorStore.getState()).toMatchObject({ adjustments, historyIndex });
});

it.each([
  ['another photo', () => openPhoto('/b.raw'), () => openPhoto('/a.raw')],
  ['another panel', () => openPanel(Panel.Adjustments), () => openPanel(Panel.Ai)],
  ['a closed panel', () => openPanel(null), () => openPanel(Panel.Ai)],
])('is off with %s, and stays off on the way back', async (_, leave, comeBack) => {
  await pressA();
  expect(shown).toBe(50);
  await leave();
  expect(shown).toBeNull();
  await comeBack();
  expect(shown).toBeNull();
});
