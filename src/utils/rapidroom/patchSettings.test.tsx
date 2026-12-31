// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it } from 'vitest';
import '../../i18n';
import { useAppInitialization } from '../../hooks/useAppInitialization';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { LibraryViewMode, ThumbnailAspectRatio, ThumbnailSize, type AppSettings } from '../../types/settings';
import { patchSettings } from './patchSettings';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialSettings = useSettingsStore.getState();
const initialUI = useUIStore.getState();
let root: Root | null = null;
let saves: AppSettings[] = [];

const wait = (ms: number) => act(async () => void (await new Promise((resolve) => setTimeout(resolve, ms))));
const countSaves = () => {
  saves = [];
  mockCommand(Invokes.SaveSettings, (args) => void saves.push((args as { settings: AppSettings }).settings));
};

const props = {
  preloadedDataRef: { current: {} },
  thumbnailSize: ThumbnailSize.Large,
  setThumbnailSize: () => {},
  thumbnailAspectRatio: ThumbnailAspectRatio.Contain,
  setThumbnailAspectRatio: () => {},
  libraryViewMode: LibraryViewMode.Flat,
  setLibraryViewMode: () => {},
};

function Harness() {
  useAppInitialization(props);
  return null;
}

afterEach(async () => {
  if (root) await act(async () => root!.unmount());
  root = null;
  useSettingsStore.setState(initialSettings, true);
  useUIStore.setState(initialUI, true);
  resetTauriMock();
});

it('saves a new profile once, with every value the app filled in', async () => {
  countSaves();
  mockCommand(Invokes.LoadSettings, () => ({ language: 'en', theme: 'dark' }));
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(<Harness />));
  await wait(20);
  await act(async () => useUIStore.getState().setUI({ leftPanelWidth: 333 }));
  await wait(700);
  const settings = saves.at(-1)!;
  expect(settings.uiVisibility).toEqual(useUIStore.getState().uiVisibility);
  expect(settings.adjustmentLayout?.openSections).toEqual(useUIStore.getState().collapsibleSectionsState);
  expect(settings).toMatchObject({ thumbnailSize: 'large', thumbnailAspectRatio: 'contain', libraryViewMode: 'flat' });
  expect(settings.sortCriteria).toBeTruthy();
  // One for the unset values, one for the panel width.
  expect(saves.length).toBeLessThanOrEqual(2);
});

it('keeps a setting that changed between the request and the save', async () => {
  countSaves();
  useSettingsStore.setState({ appSettings: { theme: 'dark' } as AppSettings });
  patchSettings({ thumbnailSize: ThumbnailSize.Small });
  void useSettingsStore.getState().handleSettingsChange({ theme: 'light' } as AppSettings);
  await wait(0);
  expect(useSettingsStore.getState().appSettings).toMatchObject({ theme: 'light', thumbnailSize: 'small' });
  expect(saves.at(-1)).toMatchObject({ theme: 'light', thumbnailSize: 'small' });
});
