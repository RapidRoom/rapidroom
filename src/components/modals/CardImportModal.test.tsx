// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
const openDialog = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: (...args: unknown[]) => openDialog(...args) }));
vi.mock('../../hooks/useRapidRoomListeners', () => ({ listen: () => Promise.resolve(() => undefined) }));
vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { success: vi.fn(), error: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) => (values ? `${key} ${JSON.stringify(values)}` : key),
  }),
}));

import CardImportModal from './CardImportModal';
import { useCardImportStore } from '../../store/useCardImportStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Invokes } from '../../types/invokes';
import type { AppSettings } from '../../types/settings';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const CARD = '/run/media/u/CARD';
const photos = ['A.ARW', 'B.ARW', 'C.JPG'].map((name) => ({ path: `${CARD}/DCIM/100MSDCF/${name}`, size: 10 }));

let root: Root | undefined;
let container: HTMLDivElement;

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => {
    if (command === Invokes.ListCardPhotos) return photos;
    if (command === Invokes.CheckAlreadyImported)
      return photos.map((p, i) => ({ path: p.path, archivedAs: i === 0 ? '/photos/2026/A.ARW' : null }));
    return null;
  });
  useSettingsStore.setState({
    appSettings: {
      importPresets: [
        {
          name: 'Trips',
          destination: '/photos',
          filenameTemplate: '{original_filename}',
          organizeByDate: true,
          dateFolderFormat: 'YYYY/MM-DD',
          deleteAfterImport: false,
        },
      ],
    } as unknown as AppSettings,
  });
  useLibraryStore.setState({ currentFolderPath: `${CARD}/DCIM` });
});

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
  useCardImportStore.getState().close();
});

async function mountFor(card: string) {
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<CardImportModal />));
  await act(async () => useCardImportStore.getState().openFor(card));
  await act(async () => undefined);
}

const checkbox = (name: string) => container.querySelector<HTMLInputElement>(`input[aria-label="${name}"]`)!;
const importButton = () =>
  Array.from(container.querySelectorAll('button')).find((b) => b.textContent === 'modals.cardImport.importSelected')!;

describe('CardImportModal', () => {
  it('unticks photos imported before and imports only the rest with the preset', async () => {
    await mountFor(CARD);

    expect(invoke).toHaveBeenCalledWith(Invokes.CheckAlreadyImported, {
      paths: photos.map((p) => p.path),
      archiveFolder: '/photos',
    });
    expect(checkbox('A.ARW').checked).toBe(false);
    expect(checkbox('B.ARW').checked).toBe(true);
    expect(checkbox('C.JPG').checked).toBe(true);
    expect(container.textContent).toContain('modals.cardImport.alreadyImported');

    await act(async () => importButton().click());

    expect(invoke).toHaveBeenCalledWith(Invokes.ImportFiles, {
      destinationFolder: '/photos',
      settings: expect.objectContaining({ filenameTemplate: '{original_filename}', organizeByDate: true }),
      sourcePaths: [photos[1].path, photos[2].path],
    });
    expect(useCardImportStore.getState().cardPath).toBeNull();
  });

  it('refuses a destination on the card itself', async () => {
    useSettingsStore.setState({ appSettings: {} as AppSettings });
    await mountFor(CARD);
    // No preset: the library folder is on the card, so it is not offered as the destination.
    expect(container.textContent).toContain('modals.cardImport.noDestination');
    expect(importButton().disabled).toBe(true);

    openDialog.mockResolvedValue(`${CARD}/DCIM/out`);
    const choose = Array.from(container.querySelectorAll('button')).find(
      (b) => b.textContent === 'modals.cardImport.chooseDestination',
    )!;
    await act(async () => choose.click());
    await act(async () => undefined);
    expect(container.textContent).toContain('modals.cardImport.destinationOnCard');
    expect(importButton().disabled).toBe(true);
    expect(invoke).not.toHaveBeenCalledWith(Invokes.ImportFiles, expect.anything());
  });

  it('says so when the already-imported check fails, instead of quietly ticking everything', async () => {
    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return photos;
      if (command === Invokes.CheckAlreadyImported) throw new Error('file is not a database');
      return null;
    });
    await mountFor(CARD);

    const alert = container.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('modals.cardImport.checkFailed');
    expect(alert?.textContent).toContain('file is not a database');
    expect(photos.every((p) => checkbox(p.path.split('/').pop()!).checked)).toBe(true);
  });
});
