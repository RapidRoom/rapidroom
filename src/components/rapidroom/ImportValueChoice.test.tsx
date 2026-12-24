// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import CatalogImportModal from '../modals/CatalogImportModal';
import { useOrganizeStore } from '../../store/useOrganizeStore';
import type { CatalogApp } from '../../types/organize';

const invoke = vi.hoisted(() => vi.fn());
vi.hoisted(() => {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
});
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('react-i18next', () => ({
  initReactI18next: { type: '3rdParty', init: () => {} },
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) =>
      [key.replace('library.importCatalog.', ''), options?.count, options?.app]
        .filter((x) => x !== undefined)
        .join(' '),
  }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;

const show = async (app: CatalogApp, conflicts: number | Promise<number>, linked = false) => {
  invoke.mockImplementation(async (command: string) => {
    if (command === 'import_catalog_preview') return { images: 10, importedBefore: linked, linked, warnings: [] };
    return command === 'import_catalog_conflicts' ? conflicts : 'job';
  });
  await act(async () => useOrganizeStore.setState({ catalogImport: { app, path: '/photos/catalog' } }));
};

const radios = () => Array.from(document.querySelectorAll<HTMLInputElement>('input[type="radio"]'));

const sent = (name: string) => invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args);

const startImport = async () => {
  const button = Array.from(document.querySelectorAll('button')).find((b) => b.textContent === 'import');
  await act(async () => button!.click());
  return invoke.mock.calls.find(([command]) => command === 'import_catalog_apply')![1].options;
};

beforeEach(async () => {
  invoke.mockReset();
  root = createRoot(document.body.appendChild(document.createElement('div')));
  await act(async () => root.render(<CatalogImportModal />));
});

afterEach(async () => {
  await act(async () => {
    useOrganizeStore.setState({ catalogImport: null });
    root.unmount();
  });
  document.body.replaceChildren();
});

describe('values set in RapidRoom and in the other app', () => {
  it('asks nothing when no photo differs, and still keeps', async () => {
    await show('lightroom', 0);
    expect(document.body.textContent).toContain('counts.images');
    expect(radios()).toHaveLength(0);
    expect(document.body.textContent).not.toContain('keptNotSent');
    expect((await startImport()).useAppValues).toBe(false);
  });

  it('says how many differ and keeps by default', async () => {
    await show('captureone', 3);
    expect(document.body.textContent).toContain('valuesDiffer 3 Capture One');
    expect(document.body.textContent).toContain('useValues Capture One');
    expect(document.body.textContent).not.toContain('keptNotSent');
    expect(radios().map((radio) => radio.checked)).toEqual([true, false]);
    expect((await startImport()).useAppValues).toBe(false);
  });

  it("takes the other app's values on request", async () => {
    await show('lightroom', 1);
    expect(document.body.textContent).toContain('keptNotSent');
    expect(document.body.textContent).not.toContain('replacesValues');
    await act(async () => radios()[1].click());
    expect(document.body.textContent).not.toContain('keptNotSent');
    expect(document.body.textContent).toContain('replacesValues');
    expect((await startImport()).useAppValues).toBe(true);
  });

  it('does not say that nothing is sent when the link is already on', async () => {
    await show('lightroom', 1, true);
    expect(radios()).toHaveLength(2);
    expect(document.body.textContent).not.toContain('keptNotSent');
  });

  it('asks again for the next catalog', async () => {
    await show('darktable', 1);
    await act(async () => radios()[1].click());
    await show('digikam', 1);
    expect(radios().map((radio) => radio.checked)).toEqual([true, false]);
  });

  it('shows the catalog and imports while it is still comparing', async () => {
    await show('lightroom', new Promise<number>(() => {}));
    expect(document.body.textContent).toContain('counts.images');
    expect(document.body.textContent).toContain('comparingValues');
    expect(radios()).toHaveLength(0);
    expect((await startImport()).useAppValues).toBe(false);
  });

  it('stops comparing when the window closes', async () => {
    await show('lightroom', new Promise<number>(() => {}));
    const [{ id }] = sent('import_catalog_conflicts');
    expect(sent('import_catalog_stop_counting')).toEqual([]);
    await act(async () => useOrganizeStore.setState({ catalogImport: null }));
    expect(sent('import_catalog_stop_counting')).toEqual([{ id }]);
  });

  it('compares each catalog once, after it was read', async () => {
    await show('darktable', 1);
    await show('digikam', 2);
    expect(sent('import_catalog_conflicts').map(({ app }) => app)).toEqual(['darktable', 'digikam']);
    expect(document.body.textContent).toContain('valuesDiffer 2');
    expect(sent('import_catalog_stop_counting')).toEqual([]);
  });
});
