// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import CommunityPage from './CommunityPage';
import type { UserPreset } from '../../hooks/usePresets';
import {
  flushCatalogWrites,
  loadPresetCatalog,
  saveCatalogPresets,
  setCatalogPresets,
  usePresetCatalog,
} from '../../store/usePresetCatalog';
import { mockCommand } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
  initReactI18next: { type: '3rdParty', init: () => {} },
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const entry = (name: string): UserPreset => ({ preset: { id: name, name, adjustments: {} } });
const names = (items: UserPreset[]) => items.map((item) => item.preset?.name);
const initialCatalog = usePresetCatalog.getState();
let file: UserPreset[];
let root: Root;
let node: HTMLDivElement;

beforeEach(async () => {
  file = [entry('Mine')];
  vi.spyOn(toast, 'error').mockReturnValue('');
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => {
      throw new Error('offline');
    }),
  );
  mockCommand(Invokes.LoadPresets, () => structuredClone(file));
  mockCommand(Invokes.SavePresets, (args) => void (file = args!.presets as UserPreset[]));
  mockCommand(Invokes.FetchCommunityPresets, () =>
    ['Film', 'Fade'].map((name) => ({ name, creator: 'someone', adjustments: {} })),
  );
  mockCommand(Invokes.SaveCommunityPreset, (args) => void (file = [...file, entry(args!.name as string)]));
  await loadPresetCatalog();
  node = document.createElement('div');
  root = createRoot(node);
  await act(async () =>
    root.render(
      <CommunityPage onBackToLibrary={vi.fn()} supportedTypes={null} imageList={[]} currentFolderPath={null} />,
    ),
  );
});

afterEach(async () => {
  await act(async () => root.unmount());
  saveCatalogPresets.cancel();
  usePresetCatalog.setState(initialCatalog, true);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const saveButtons = () =>
  [...node.querySelectorAll('button')].filter((button) => button.textContent?.includes('library.community.actionSave'));

it('keeps presets of the Community page when the presets change afterwards', async () => {
  // A change that is not in the file yet must survive, too.
  const changed = [...usePresetCatalog.getState().presets, entry('Just made')];
  setCatalogPresets(changed);
  saveCatalogPresets(changed);

  await act(async () => saveButtons().forEach((button) => button.click()));
  const shown = usePresetCatalog.getState().presets;
  expect(names(shown).sort()).toEqual(['Fade', 'Film', 'Just made', 'Mine']);

  const next = [...shown, entry('Later')];
  setCatalogPresets(next);
  saveCatalogPresets(next);
  await flushCatalogWrites();
  expect(names(file)).toEqual(expect.arrayContaining(['Fade', 'Film', 'Just made', 'Mine', 'Later']));
});

it('says so when a preset could not be saved', async () => {
  mockCommand(Invokes.SaveCommunityPreset, () => {
    throw new Error('disk full');
  });
  await act(async () => saveButtons()[0].click());
  expect(toast.error).toHaveBeenCalledWith('editor.presets.toasts.importFailed');
});
