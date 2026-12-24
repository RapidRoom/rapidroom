// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import type { SelectedImage } from '../../types/editor';
import { type AppSettings } from '../../types/settings';
import { Panel } from '../../types/ui';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { forgetLibraryChanges, recordLibraryChange } from '../../utils/libraryUndo';
import { useLibraryNavigator } from '../useLibraryNavigator';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialUi = useUIStore.getState();
let root: Root;
let undone: ReturnType<typeof vi.fn<() => Promise<boolean>>>;

const exposure = () => useEditorStore.getState().adjustments.exposure;
const press = (code: string) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, ctrlKey: true, bubbles: true }));
  });
const slide = (value: number) => {
  const edited = { ...INITIAL_ADJUSTMENTS, exposure: value };
  useEditorStore.getState().setEditor({ adjustments: edited });
  useEditorStore.getState().pushHistory(edited);
};

beforeEach(async () => {
  vi.useFakeTimers();
  resetTauriMock();
  mockCommand('get_folder_tree', () => null);
  forgetLibraryChanges();
  useUIStore.setState(initialUi, true);
  useUIStore.setState({
    activeView: 'library',
    activePanels: { ...initialUi.activePanels, rightTop: Panel.Adjustments },
    uiVisibility: { ...initialUi.uiVisibility, rightPanel: true },
  });
  useEditorStore.setState({ selectedImage: { path: '/a.jpg', isReady: true } as SelectedImage });
  useEditorStore.getState().resetHistory(structuredClone(INITIAL_ADJUSTMENTS), '/a.jpg');
  useLibraryStore.setState({ libraryActivePath: '/a.jpg', rootPaths: [] });
  function Harness() {
    useLibraryNavigator({
      handleSelectAlbum: vi.fn(),
      handleSelectSubfolder: vi.fn(),
      refreshAllFolderTrees: vi.fn(),
    });
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  undone = vi.fn(async () => true);
  recordLibraryChange({ label: 'Rating', undo: undone, redo: vi.fn(async () => true) });
  vi.advanceTimersByTime(10);
  slide(2.49);
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.useRealTimers();
});

it('takes back the slider change made after a rating, then the rating, while the panel shows the photo', async () => {
  await press('KeyZ');
  expect(exposure()).toBe(0);
  expect(undone).not.toHaveBeenCalled();
  await press('KeyZ');
  expect(undone).toHaveBeenCalledOnce();
  await press('KeyY');
  await press('KeyY');
  expect(exposure()).toBe(2.49);
});

it('keeps to the Library steps when no panel shows the photo', async () => {
  useUIStore.setState({ uiVisibility: { ...initialUi.uiVisibility, rightPanel: false } });
  await press('KeyZ');
  expect(undone).toHaveBeenCalledOnce();
  expect(exposure()).toBe(2.49);
});

it("leaves the previous photo's history alone while the clicked photo is still loading", async () => {
  useEditorStore.setState({ selectedImage: { path: '/b.jpg', isReady: false } as SelectedImage });
  useLibraryStore.setState({ libraryActivePath: '/b.jpg' });
  await press('KeyZ');
  expect(undone).toHaveBeenCalledOnce();
  expect(exposure()).toBe(2.49);
});

it('keeps to the Library steps while Auto Sync would send the old slider value to the other selected photos', async () => {
  useSettingsStore.setState({ appSettings: { copyPasteSettings: { autoSync: true } } as AppSettings });
  useLibraryStore.setState({ multiSelectedPaths: ['/a.jpg', '/b.jpg'] });
  await press('KeyZ');
  expect(undone).toHaveBeenCalledOnce();
  expect(exposure()).toBe(2.49);
  useSettingsStore.setState({ appSettings: null });
  useLibraryStore.setState({ multiSelectedPaths: [] });
});
