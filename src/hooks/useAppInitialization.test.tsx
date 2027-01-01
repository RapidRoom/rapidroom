// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import '../i18n';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { useProcessStore } from '../store/useProcessStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { Invokes } from '../types/invokes';
import { LibraryViewMode, ThumbnailAspectRatio, ThumbnailSize } from '../types/settings';
import { useAppInitialization } from './useAppInitialization';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialSettings = useSettingsStore.getState();
const initialProcess = useProcessStore.getState();
let root: Root | null = null;

const props = {
  preloadedDataRef: { current: {} },
  thumbnailSize: ThumbnailSize.Medium,
  setThumbnailSize: () => {},
  thumbnailAspectRatio: ThumbnailAspectRatio.Cover,
  setThumbnailAspectRatio: () => {},
  libraryViewMode: LibraryViewMode.Flat,
  setLibraryViewMode: () => {},
};

function Harness() {
  useAppInitialization(props);
  return null;
}

afterEach(async () => {
  await act(async () => root?.unmount());
  root = null;
  useSettingsStore.setState(initialSettings, true);
  useProcessStore.setState(initialProcess, true);
  resetTauriMock();
});

const openWithFiles = { paths: ['/photos/a.arw'], skipped: 0, immichAsset: null };

it.each([
  ['are read', () => ({ language: 'en', theme: 'dark' })],
  [
    'cannot be read',
    () => {
      throw new Error('settings.json is broken');
    },
  ],
])('opens the photo the app was started with when the settings %s', async (_name, settings) => {
  const ready = vi.fn(() => ({ openWithFiles }));
  mockCommand(Invokes.LoadSettings, settings);
  mockCommand('frontend_ready', ready);
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(<Harness />));
  await vi.waitFor(() => expect(ready).toHaveBeenCalledTimes(1));
  await vi.waitFor(() => expect(useProcessStore.getState().filesToOpen).toEqual(openWithFiles));
});
