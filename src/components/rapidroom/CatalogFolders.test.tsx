// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import CatalogImportModal from '../modals/CatalogImportModal';
import { useOrganizeStore } from '../../store/useOrganizeStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { AppSettings } from '../../types/settings';

const { invoke, open } = vi.hoisted(() => {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  return { invoke: vi.fn(), open: vi.fn() };
});
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open }));
vi.mock('react-i18next', () => ({
  initReactI18next: { type: '3rdParty', init: () => {} },
  useTranslation: () => ({ t: (key: string) => key }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let savedMappings: Record<string, string> | undefined;

/** Finds the folder once the settings on the disk have a place for it, as the backend does. */
const preview = () => {
  const path = savedMappings?.['D:/Photos/'];
  return {
    images: 12,
    foldersNotFound: path ? 0 : 1,
    warnings: [],
    folders: [{ catalogPath: 'D:/Photos/', path: path ?? 'D:\\Photos', found: !!path, relinked: !!path, photos: 12 }],
  };
};

const list = () => document.querySelector('[data-testid="catalog-folders"]');
const relink = () => act(async () => list()!.querySelector('button')!.click());

beforeEach(async () => {
  savedMappings = { 'E:/': '/mnt/e' };
  useSettingsStore.setState({ appSettings: { lightroomPathMappings: savedMappings } as unknown as AppSettings });
  invoke.mockReset().mockImplementation(async (command: string, args) => {
    if (command === 'save_settings') savedMappings = args.settings.lightroomPathMappings;
    return command === 'import_catalog_preview' ? preview() : 0;
  });
  open.mockReset().mockResolvedValue('/mnt/nas/Photos');
  root = createRoot(document.body.appendChild(document.createElement('div')));
  await act(async () => root.render(<CatalogImportModal />));
  await act(async () => useOrganizeStore.setState({ catalogImport: { app: 'lightroom', path: '/c.lrcat' } }));
});

afterEach(async () => {
  await act(async () => {
    useOrganizeStore.setState({ catalogImport: null });
    root.unmount();
  });
  document.body.replaceChildren();
});

it('finds the photos of a Windows catalog in the folder the user chooses', async () => {
  expect(list()!.textContent).toContain('D:/Photos/');
  expect(list()!.textContent).toContain('modals.lightroomImport.notFound');

  await relink();

  expect(savedMappings).toEqual({ 'E:/': '/mnt/e', 'D:/Photos/': '/mnt/nas/Photos' });
  expect(list()!.textContent).toContain('→ /mnt/nas/Photos');
  expect(list()!.textContent).not.toContain('modals.lightroomImport.notFound');
});

it('changes nothing when no folder is chosen', async () => {
  open.mockResolvedValue(null);
  await relink();
  expect(savedMappings).toEqual({ 'E:/': '/mnt/e' });
  expect(invoke.mock.calls.filter(([command]) => command === 'import_catalog_preview')).toHaveLength(1);
});

const NOT_SENT = 'library.importCatalog.relinkedNotSent';
const syncSwitch = () =>
  [...document.querySelectorAll('label')]
    .find((label) => label.textContent?.includes('library.importCatalog.keepSynced'))!
    .querySelector('input')!;

it('says that changes in a relinked folder do not go back to a synced catalog', async () => {
  expect(list()!.textContent).not.toContain(NOT_SENT);
  await relink();
  expect(list()!.textContent).toContain(NOT_SENT);

  await act(async () => syncSwitch().click());
  expect(list()!.textContent).not.toContain(NOT_SENT);
});

const toggles = () =>
  [...document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')].map((input) => input.checked);

it('keeps the choices of the window when a folder is relinked', async () => {
  const before = toggles();
  for (const input of document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'))
    await act(async () => input.click());
  const chosen = before.map((checked) => !checked);
  expect(before.length).toBeGreaterThan(1);
  expect(toggles()).toEqual(chosen);

  await relink();

  expect(list()!.textContent).toContain('→ /mnt/nas/Photos');
  expect(toggles()).toEqual(chosen);
});

it.each([null, { app: 'lightroom', path: '/other.lrcat' } as const])(
  'does not come back when it closed or shows another catalog meanwhile: %o',
  async (catalogImport) => {
    let choose = (_folder: string) => {};
    open.mockReturnValue(new Promise((resolve) => (choose = resolve)));
    await relink();
    await act(async () => useOrganizeStore.setState({ catalogImport }));
    await act(async () => choose('/mnt/nas/Photos'));

    expect(savedMappings?.['D:/Photos/']).toBe('/mnt/nas/Photos');
    expect(useOrganizeStore.getState().catalogImport).toEqual(catalogImport);
  },
);
