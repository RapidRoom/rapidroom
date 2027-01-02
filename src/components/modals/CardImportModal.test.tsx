// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
const openDialog = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: (...args: unknown[]) => openDialog(...args) }));
const listeners = new Map<string, (event: { payload: unknown }) => void>();
vi.mock('../../hooks/useRapidRoomListeners', () => ({
  listen: (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, handler);
    return Promise.resolve(() => undefined);
  },
}));
vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { success: vi.fn(), error: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) => (values ? `${key} ${JSON.stringify(values)}` : key),
  }),
}));

import i18n from 'i18next';
import en from '../../i18n/locales/rapidroom/en.json';
import CardImportModal from './CardImportModal';
import { useCardImportStore } from '../../store/useCardImportStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { Invokes } from '../../types/invokes';
import type { AppSettings } from '../../types/settings';
import type { ImportCheck } from '../../utils/importPresets';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const CARD = '/run/media/u/CARD';
const photos = ['A.ARW', 'B.ARW', 'C.JPG'].map((name) => ({
  path: `${CARD}/DCIM/100MSDCF/${name}`,
  size: 10,
  kind: name.endsWith('.JPG') ? 'image' : 'raw',
}));

const nothing = { proxies: 0, others: [], unreadable: [] };
let root: Root | undefined;
let container: HTMLDivElement;

beforeEach(() => {
  listeners.clear();
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => {
    if (command === Invokes.ListCardPhotos) return { photos, stays: nothing };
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
const button = (text: string) => Array.from(container.querySelectorAll('button')).find((b) => b.textContent === text)!;
const importButton = () => button('modals.cardImport.importSelected');

describe('CardImportModal', () => {
  it('unticks photos imported before and imports only the rest with the preset', async () => {
    await mountFor(CARD);

    expect(invoke).toHaveBeenCalledWith(Invokes.CheckAlreadyImported, {
      paths: photos.map((p) => p.path),
      archiveFolder: '/photos',
      checkId: expect.any(Number),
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
      cardFolder: CARD,
      skipImported: false,
      ejectCard: false,
      secondCopy: null,
    });
    expect(useCardImportStore.getState().cardPath).toBeNull();
  });

  const ejectSwitch = () =>
    Array.from(container.querySelectorAll('label'))
      .find((label) => label.textContent?.startsWith('modals.importSettings.ejectCard'))
      ?.querySelector('input') ?? null;

  it('offers to eject only a removable card, off until asked, and remembers the choice', async () => {
    await mountFor(CARD);
    expect(invoke).toHaveBeenCalledWith(Invokes.RemovableImportSource, {
      paths: [CARD],
    });
    expect(ejectSwitch()).toBeNull();

    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return { photos, stays: nothing };
      if (command === Invokes.RemovableImportSource) return 'CARD';
      if (command === Invokes.CheckAlreadyImported) return [];
      return null;
    });
    await act(async () => useCardImportStore.getState().close());
    await act(async () => useCardImportStore.getState().openFor(CARD));
    await act(async () => undefined);

    const toggle = ejectSwitch()!;
    expect(toggle.checked).toBe(false);
    await act(async () => toggle.click());
    expect(useSettingsStore.getState().appSettings?.ejectCardAfterImport).toBe(true);

    await act(async () => importButton().click());
    expect(invoke).toHaveBeenCalledWith(Invokes.ImportFiles, expect.objectContaining({ ejectCard: true }));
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

  it('says what stays on the card, and hands it to the summary of the import', async () => {
    const stays = { proxies: 2, others: [{ name: '.WAV', count: 3 }], unreadable: ['DCIM/101MSDCF'] };
    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return { photos, stays };
      return [];
    });
    await i18n.init({ lng: 'en', resources: { en: { translation: en } } });
    await mountFor(CARD);
    expect(container.querySelector('[data-testid="card-import-stays"]')?.textContent).toBe(
      'Stays on the card: folders that couldn’t be read (DCIM/101MSDCF), .WAV (3), small proxy copies of the videos (2)',
    );
    await act(async () => importButton().click());
    expect(useProcessStore.getState().importState.stays).toEqual(stays);
  });

  it('counts the clips, marks them, and imports them with the photos', async () => {
    const clip = { path: `${CARD}/PRIVATE/M4ROOT/CLIP/C0001.MP4`, size: 10, kind: 'video' };
    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return { photos: [...photos, clip], stays: nothing };
      if (command === Invokes.CheckAlreadyImported) return [];
      return null;
    });
    await mountFor(CARD);
    expect(status()).toBe('modals.cardImport.summary {"photos":3,"videos":1,"imported":0,"selected":4}');
    const marks = container.querySelectorAll('[aria-label="modals.cardImport.video"]');
    expect(Array.from(marks, (mark) => mark.closest('li')?.textContent)).toEqual(['C0001.MP4']);

    await act(async () => importButton().click());
    expect(invoke).toHaveBeenCalledWith(
      Invokes.ImportFiles,
      expect.objectContaining({ sourcePaths: [...photos.map((p) => p.path), clip.path] }),
    );
  });

  it('imports only the file types that are shown', async () => {
    await mountFor(CARD);
    const jpeg = button('JPEG 1');
    await act(async () => jpeg.click());
    expect(checkbox('C.JPG')).toBeNull();
    expect(status()).toContain('"selected":1');

    await act(async () => button('modals.cardImport.selectAll').click());
    await act(async () => importButton().click());
    expect(invoke).toHaveBeenCalledWith(
      Invokes.ImportFiles,
      expect.objectContaining({ sourcePaths: [photos[0].path, photos[1].path] }),
    );
  });

  it('counts what was not ticked or was hidden among what stays on the card', async () => {
    await mountFor(CARD);
    await act(async () => button('JPEG 1').click());
    await act(async () => importButton().click());
    // A.ARW was imported before; C.JPG is hidden.
    expect(useProcessStore.getState().importState.stays?.others).toEqual([{ name: '.JPG', count: 1 }]);
  });

  it('keeps the ticks of a hidden file type when the others are unticked', async () => {
    await mountFor(CARD);
    await act(async () => button('JPEG 1').click());
    await act(async () => button('modals.copyPaste.selectNone').click());
    expect(importButton().disabled).toBe(true);
    await act(async () => button('JPEG 1').click());
    expect(checkbox('B.ARW').checked).toBe(false);
    expect(checkbox('C.JPG').checked).toBe(true);
  });

  it('asks for pictures only in the picture view, and only for the files in sight', async () => {
    const many = Array.from({ length: 3000 }, (_, i) => ({ path: `${CARD}/DCIM/${i}.ARW`, size: 1, kind: 'raw' }));
    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return { photos: many, stays: nothing };
      return command === Invokes.CheckAlreadyImported ? [] : null;
    });
    const previewed = () => invoke.mock.calls.filter(([command]) => command === Invokes.GetCardPreview).length;
    const handleSettingsChange = vi.fn(async (appSettings: AppSettings) => useSettingsStore.setState({ appSettings }));
    useSettingsStore.setState({ handleSettingsChange });
    await mountFor(CARD);
    const shown = container.querySelectorAll('li').length;
    expect(shown).toBeLessThan(20);
    expect(previewed()).toBe(shown);

    await act(async () => container.querySelector<HTMLElement>('[aria-label="library.viewMode.list"]')!.click());
    expect(handleSettingsChange).toHaveBeenCalledWith(expect.objectContaining({ cardImportView: 'list' }));
    expect(previewed()).toBe(shown);
    expect(container.querySelectorAll('li').length).toBeLessThan(40);
    expect(status()).toContain('"selected":3000');
  });

  it('reads the card anew when another one appears at the same path', async () => {
    await mountFor(CARD);
    expect(status()).toContain('"photos":3');
    const other = { path: `${CARD}/DCIM/100MSDCF/A.ARW`, size: 20, kind: 'raw' };
    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return { photos: [other], stays: nothing };
      if (command === Invokes.CheckAlreadyImported) return [{ path: other.path, archivedAs: null }];
      return null;
    });
    await act(async () => listeners.get('card-inserted')?.({ payload: { path: CARD, name: 'CARD' } }));
    await act(async () => undefined);
    expect(status()).toContain('"photos":1');
    expect(checkbox('A.ARW').checked).toBe(true);
  });

  it('says so when the already-imported check fails, instead of quietly ticking everything', async () => {
    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.ListCardPhotos) return { photos, stays: nothing };
      if (command === Invokes.CheckAlreadyImported) throw new Error('file is not a database');
      return null;
    });
    await mountFor(CARD);

    const alert = container.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain('modals.cardImport.checkFailed');
    expect(alert?.textContent).toContain('file is not a database');
    expect(photos.every((p) => checkbox(p.path.split('/').pop()!).checked)).toBe(true);
  });

  /** A card whose check is still running: `finish` lets the last one answer. */
  function slowCheck() {
    const check = { ids: [] as number[], finish: (_result: unknown) => undefined as void };
    invoke.mockImplementation(async (command: string, args: { checkId: number }) => {
      if (command === Invokes.ListCardPhotos) return { photos, stays: nothing };
      if (command !== Invokes.CheckAlreadyImported) return null;
      check.ids.push(args.checkId);
      return new Promise((resolve) => (check.finish = resolve));
    });
    return check;
  }
  const stopped = () =>
    invoke.mock.calls.filter(([command]) => command === Invokes.CancelImportCheck).map(([, args]) => args.checkId);
  const status = () => container.querySelector('[data-testid="card-import-status"]')!.textContent;

  it('counts the photos checked so far', async () => {
    const check = slowCheck();
    await mountFor(CARD);
    expect(status()).toBe('modals.cardImport.checking {"current":0,"total":3}');

    const progress = listeners.get('import-check-progress')!;
    await act(async () => progress({ payload: { checkId: check.ids[0], current: 2, total: 3 } }));
    expect(status()).toBe('modals.cardImport.checking {"current":2,"total":3}');
    await act(async () => progress({ payload: { checkId: check.ids[0] - 1, current: 3, total: 3 } }));
    expect(status()).toBe('modals.cardImport.checking {"current":2,"total":3}');
  });

  it('imports everything without waiting for the check, and stops it', async () => {
    const check = slowCheck();
    await mountFor(CARD);
    expect(importButton().disabled).toBe(false);

    await act(async () => importButton().click());

    expect(invoke).toHaveBeenCalledWith(
      Invokes.ImportFiles,
      expect.objectContaining({ cardFolder: CARD, skipImported: true }),
    );
    expect(invoke).toHaveBeenCalledWith(
      Invokes.ImportFiles,
      expect.objectContaining({ sourcePaths: photos.map((p) => p.path) }),
    );
    expect(stopped()).toEqual(check.ids);
  });

  it('stops the check when the dialog closes or another card is chosen', async () => {
    const check = slowCheck();
    await mountFor(CARD);
    expect(stopped()).toEqual([]);

    await act(async () => useCardImportStore.getState().openFor('/run/media/u/OTHER'));
    await act(async () => undefined);
    expect(stopped()).toContain(check.ids[0]);

    await act(async () => useCardImportStore.getState().close());
    expect(stopped()).toEqual(expect.arrayContaining(check.ids));
  });

  it('keeps everything ticked and unmarked when a later check fails', async () => {
    const check = slowCheck();
    await mountFor(CARD);
    await act(async () => check.finish([{ path: photos[0].path, archivedAs: '/photos/2026/A.ARW' }]));
    expect(checkbox('A.ARW').checked).toBe(false);

    invoke.mockImplementation(async (command: string) => {
      if (command === Invokes.CheckAlreadyImported) throw new Error('The card was removed');
      return null;
    });
    openDialog.mockResolvedValue('/elsewhere');
    const choose = Array.from(container.querySelectorAll('button')).find(
      (b) => b.textContent === 'modals.cardImport.chooseDestination',
    )!;
    await act(async () => choose.click());
    await act(async () => undefined);

    expect(container.querySelector('[role="alert"]')?.textContent).toContain('The card was removed');
    expect(checkbox('A.ARW').checked).toBe(true);
    expect(container.textContent).not.toContain('modals.cardImport.alreadyImported');
  });

  describe('second copy', () => {
    const second = { problem: null as string | null, sameDrive: false, lacking: [] as ImportCheck[] };
    const inLibrary = (i: number) => ({ path: photos[i].path, archivedAs: `/photos/2026/${i}.ARW` });
    const turnOn = (folder = '/backup') =>
      useSettingsStore.setState((state) => ({
        appSettings: { ...state.appSettings!, importSecondCopy: { on: true, folder } },
      }));
    const secondSwitch = () =>
      Array.from(container.querySelectorAll('label'))
        .find((label) => label.textContent?.startsWith('modals.cardImport.secondCopy.label'))!
        .querySelector('input')!;
    const imported = () => invoke.mock.calls.find(([command]) => command === Invokes.ImportFiles)?.[1];

    beforeEach(() => {
      Object.assign(second, { problem: null, sameDrive: false, lacking: [] });
      invoke.mockImplementation(async (command: string) => {
        if (command === Invokes.ListCardPhotos) return { photos, stays: nothing };
        if (command === Invokes.CheckAlreadyImported)
          return photos.map((p, i) => ({ path: p.path, archivedAs: i < 2 ? `/photos/2026/${i}.ARW` : null }));
        if (command === Invokes.LookAtSecondFolder) return { problem: second.problem, sameDrive: second.sameDrive };
        if (command === Invokes.CheckSecondCopies) return second.lacking;
        return null;
      });
    });

    it('is off until a folder is chosen, and is remembered', async () => {
      await mountFor(CARD);
      expect(secondSwitch().checked).toBe(false);

      openDialog.mockResolvedValueOnce(null);
      await act(async () => secondSwitch().click());
      expect(useSettingsStore.getState().appSettings?.importSecondCopy).toBeUndefined();

      openDialog.mockResolvedValueOnce('/backup');
      await act(async () => secondSwitch().click());
      expect(useSettingsStore.getState().appSettings?.importSecondCopy).toEqual({ on: true, folder: '/backup' });
      await act(async () => importButton().click());
      expect(imported()).toMatchObject({
        sourcePaths: [photos[2].path],
        secondCopy: { folder: '/backup', onlySecond: {} },
      });
    });

    it('ticks imported photos that lack their second copy, and lets go of them when it is turned off', async () => {
      second.lacking = [inLibrary(1)];
      turnOn();
      await mountFor(CARD);
      expect(['A.ARW', 'B.ARW', 'C.JPG'].map((name) => checkbox(name).checked)).toEqual([false, true, true]);
      expect(container.textContent).toContain('modals.cardImport.secondCopy.oneOfTwo');

      await act(async () => checkbox('C.JPG').click());
      await act(async () => secondSwitch().click());
      expect(['A.ARW', 'B.ARW', 'C.JPG'].map((name) => checkbox(name).checked)).toEqual([false, false, false]);

      await act(async () => secondSwitch().click());
      await act(async () => importButton().click());
      expect(imported()).toMatchObject({
        sourcePaths: [photos[1].path],
        secondCopy: { folder: '/backup', onlySecond: { [photos[1].path]: '/photos/2026/1.ARW' } },
      });
    });

    it('offers what lies only in the second folder as new, and only while that is on', async () => {
      const toldToAdd = [{ path: photos[0].path, archivedAs: null }];
      second.lacking = toldToAdd;
      turnOn();
      await mountFor(CARD);
      expect(invoke).toHaveBeenCalledWith(
        Invokes.CheckSecondCopies,
        expect.objectContaining({ folder: '/backup', destination: expect.any(String) }),
      );
      expect(['A.ARW', 'B.ARW', 'C.JPG'].map((name) => checkbox(name).checked)).toEqual([true, false, true]);
      expect(container.textContent).not.toContain('modals.cardImport.secondCopy.oneOfTwo');
      expect(container.querySelector('[data-testid="second-copy-status"]')).toBeNull();
      expect(container.querySelector('[data-testid="card-import-status"]')?.textContent).toContain('"imported":1');

      await act(async () => secondSwitch().click());
      expect(checkbox('A.ARW').checked).toBe(false);
      await act(async () => secondSwitch().click());
      await act(async () => importButton().click());
      expect(imported()).toMatchObject({
        sourcePaths: [photos[0].path, photos[2].path],
        secondCopy: { folder: '/backup', onlySecond: {} },
      });
    });

    it('blocks the import only for a wrong folder, not for a drive that is away', async () => {
      turnOn();
      second.problem = 'missing';
      await mountFor(CARD);
      const note = () => container.querySelector('[data-testid="second-copy-note"]')?.textContent;
      expect(note()).toBe('modals.cardImport.secondCopy.missing');
      expect(importButton().disabled).toBe(false);
      expect(invoke).not.toHaveBeenCalledWith(Invokes.CheckSecondCopies, expect.anything());

      second.problem = 'inDestination';
      await act(async () => turnOn('/photos/backup'));
      await act(async () => undefined);
      expect(note()).toBe('modals.cardImport.secondCopy.inDestination');
      expect(importButton().disabled).toBe(true);
    });

    it('looks again for a drive that is away, and finds what lacks its second copy', async () => {
      vi.useFakeTimers();
      try {
        turnOn();
        second.problem = 'missing';
        second.lacking = [inLibrary(0)];
        await mountFor(CARD);
        expect(checkbox('A.ARW').checked).toBe(false);
        second.problem = null;
        await act(async () => vi.advanceTimersByTimeAsync(3100));
        expect(container.querySelector('[data-testid="second-copy-note"]')).toBeNull();
        expect(checkbox('A.ARW').checked).toBe(true);
      } finally {
        vi.useRealTimers();
      }
    });

    it('says when it could not look, and counts those photos as staying on the card', async () => {
      const answer = invoke.getMockImplementation()!;
      invoke.mockImplementation(async (command: string) => {
        if (command === Invokes.CheckSecondCopies) throw 'disk error';
        return answer(command);
      });
      turnOn();
      await mountFor(CARD);
      expect(container.querySelector('[role="alert"]')?.textContent).toContain('disk error');
      await act(async () => importButton().click());
      expect(useProcessStore.getState().importState.stays?.others).toEqual([{ name: '.ARW', count: 2 }]);
    });

    it('warns of a folder that the library shows', async () => {
      useLibraryStore.setState({ rootPaths: ['/photos', '/backup'] });
      turnOn('/backup/cards');
      await mountFor(CARD);
      expect(container.querySelector('[data-testid="second-copy-note"]')?.textContent).toBe(
        'modals.cardImport.secondCopy.inLibrary',
      );
      expect(importButton().disabled).toBe(false);
    });
  });
});
