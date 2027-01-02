// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';
import { type Album, type ImageFile, SortDirection } from '../types/library';
import type { AppSettings } from '../types/settings';
import { mockCommand, resetTauriMock } from '../test/tauriMock';

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const library = useLibraryStore.getState();
const settings = useSettingsStore.getState();
const ui = useUIStore.getState();
const shown = ['/p/1.jpg', '/p/2.jpg', '/p/10.jpg'];

function Harness() {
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

const press = (init: KeyboardEventInit) =>
  act(async () => void window.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, ...init })));

afterEach(() => {
  useLibraryStore.setState(library, true);
  useSettingsStore.setState(settings, true);
  useUIStore.setState(ui, true);
});

it('copies, collects, stacks and merges the selection in the order shown', async () => {
  resetTauriMock();
  const added = vi.fn();
  const stacked = vi.fn(() => []);
  const merged = vi.fn(() => ({ path: '/p/1_Hdr.dng', unalignedCount: 0 }));
  mockCommand(Invokes.ReadBracketFacts, () => [{ merged: null, isWritable: true }]);
  mockCommand(Invokes.MergeHdrInBackground, merged);
  mockCommand(Invokes.AddToAlbum, added);
  mockCommand(Invokes.EditPhotoStack, stacked);
  useUIStore.setState({ activeView: 'library', isSettingsOpen: false });
  useSettingsStore.setState({
    osPlatform: 'linux',
    appSettings: {
      keybinds: { copy_files: ['ctrl', 'KeyY'], add_to_target_album: ['KeyB'] },
    } as unknown as AppSettings,
  });
  useLibraryStore.setState({
    albumTree: [{ type: 'album', kind: 'quick', id: 'quick', name: 'Quick', images: [] } as unknown as Album],
    imageList: shown.map((path) => ({ path, modified: 0 }) as ImageFile),
    multiSelectedPaths: [shown[1], shown[2], shown[0]],
    sortCriteria: { key: 'name', order: SortDirection.Ascending },
  });
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));

  await press({ code: 'KeyY', key: 'y', ctrlKey: true });
  expect(useProcessStore.getState().copiedFilePaths).toEqual(shown);
  await press({ code: 'KeyB', key: 'b' });
  await vi.waitFor(() => expect(added).toHaveBeenCalledWith(expect.objectContaining({ paths: shown })));
  await press({ code: 'KeyH', key: 'h', ctrlKey: true, shiftKey: true });
  await vi.waitFor(() => expect(merged).toHaveBeenCalledWith(expect.objectContaining({ paths: shown })));
  await press({ code: 'KeyG', key: 'g', ctrlKey: true });
  await vi.waitFor(() =>
    expect(stacked).toHaveBeenCalledWith(expect.objectContaining({ paths: [shown[1], shown[0], shown[2]] })),
  );
  await act(async () => root.unmount());
});
