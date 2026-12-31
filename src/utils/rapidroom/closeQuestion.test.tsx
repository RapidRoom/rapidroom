// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '../../i18n';
import ConfirmModal from '../../components/modals/ConfirmModal';
import { debouncedSave, editorCloseGuard, waitForPendingEditorSaves } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { toggleKeyword } from '../../store/useOrganizeStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { useVideoExportStore } from '../../store/videoExport';
import { mockCommand } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Status } from '../../types/export';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { markEditorDraftLoaded } from '../editorAutosave';
import { guardWindowClose, watchWindowClose } from '../windowClose';
import { askBeforeClose, isAskingBeforeClose } from './closeQuestion';
import { moveWithEdits } from './moveWithEdits';
import { runWhenRead } from './pendingValues';
import { unfinishedFilesCloseGuard } from './unfinishedFiles';

type CloseHandler = (event: { preventDefault(): void }) => Promise<void>;
const mocks = vi.hoisted(() => ({
  ask: vi.fn(async () => true),
  unminimize: vi.fn(),
  setFocus: vi.fn(),
  requestClose: undefined as CloseHandler | undefined,
}));
vi.mock('@tauri-apps/plugin-dialog', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tauri-apps/plugin-dialog')>()),
  ask: mocks.ask,
}));
vi.mock('@tauri-apps/api/window', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tauri-apps/api/window')>()),
  getCurrentWindow: () => ({
    unminimize: mocks.unminimize,
    setFocus: mocks.setFocus,
    onCloseRequested: async (handler: CloseHandler) => void (mocks.requestClose = handler),
  }),
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const OPTIONS = { okLabel: 'Close anyway', cancelLabel: 'Cancel' };
const showModal = vi.fn();
let root: Root;

/** The page's one confirm dialog, as `AppModals` mounts it. */
const Page = () => {
  const state = useUIStore((s) => s.confirmModalState);
  const close = () =>
    useUIStore.getState().setUI((s) => ({ confirmModalState: { ...s.confirmModalState, isOpen: false } }));
  return <ConfirmModal {...state} onClose={close} />;
};

const drawPage = () => act(async () => root.render(<Page />));
const passTime = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const button = (text: string) => [...document.querySelectorAll('button')].find((b) => b.textContent === text)!;
const isUp = () => useUIStore.getState().confirmModalState.isOpen;

async function ask(options: Parameters<typeof askBeforeClose>[1] = OPTIONS) {
  const answers: boolean[] = [];
  await act(async () => void askBeforeClose('Edits are not saved.', options).then((a) => answers.push(a)));
  await passTime(20);
  return answers;
}

beforeEach(async () => {
  vi.useFakeTimers();
  mocks.unminimize.mockResolvedValue(undefined);
  mocks.setFocus.mockResolvedValue(undefined);
  mocks.ask.mockClear();
  showModal.mockClear();
  HTMLDialogElement.prototype.showModal = showModal;
  root = createRoot(document.body.appendChild(document.createElement('div')));
});

afterEach(async () => {
  await act(async () => useUIStore.getState().setUI({ confirmModalState: { isOpen: false } }));
  await passTime(400);
  act(() => root.unmount());
  document.body.innerHTML = '';
  debouncedSave.cancel();
  vi.useRealTimers();
});

it('opens above other dialogs, on the safe button, and Enter or Escape keeps the window open', async () => {
  await drawPage();
  const answers = await ask();

  expect(showModal).toHaveBeenCalledTimes(1);
  expect(button('Cancel').closest('dialog')).not.toBeNull();
  expect(document.activeElement).toBe(button('Cancel'));
  expect(mocks.setFocus).toHaveBeenCalled();

  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  });
  expect(answers).toEqual([]);
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  expect(answers).toEqual([false]);
  expect(isUp()).toBe(false);
  expect(mocks.ask).not.toHaveBeenCalled();
});

it('closes the window on a click on "Close anyway"', async () => {
  await drawPage();
  const answers = await ask();

  await act(async () => button('Close anyway').click());
  expect(answers).toEqual([true]);
  expect(isAskingBeforeClose()).toBe(false);
});

it('stays one question on a second close request, which counts as no', async () => {
  await drawPage();
  const first = await ask();
  const second = await ask();
  const guard = vi.fn(async () => true);
  await expect(editorCloseGuard(guard)).resolves.toBe(false);

  expect(second).toEqual([false]);
  expect(guard).not.toHaveBeenCalled();
  expect(first).toEqual([]);
  expect(isUp()).toBe(true);
  await act(async () => button('Close anyway').click());
  expect(first).toEqual([true]);
});

it('can be asked again after another question took its place', async () => {
  await drawPage();
  const answers = await ask();

  await act(async () => useUIStore.getState().setUI({ confirmModalState: { isOpen: true, message: 'Other' } }));
  expect(answers).toEqual([false]);
  expect(isAskingBeforeClose()).toBe(false);
  expect(isUp()).toBe(true);
});

it("uses the system's dialog when the page cannot show its own", async () => {
  const answers = await ask();
  await passTime(2000);

  expect(mocks.ask).toHaveBeenCalledWith('Edits are not saved.', {
    title: 'Unsaved edits',
    kind: 'warning',
    ...OPTIONS,
  });
  expect(answers).toEqual([true]);
  expect(isUp()).toBe(false);
});

it('closes by itself once a slow save is done', async () => {
  let finishWrite!: () => void;
  mockCommand(
    Invokes.SaveMetadataAndUpdateThumbnail,
    () => new Promise<void>((resolve) => void (finishWrite = resolve)),
  );
  const image = { path: '/photos/slow.NEF', exif: {}, width: 100, height: 100, isRaw: true, isReady: true };
  useEditorStore.setState({ selectedImage: { ...image, thumbnailUrl: '' }, adjustments: { ...INITIAL_ADJUSTMENTS } });
  useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } });
  await drawPage();

  const answers: boolean[] = [];
  await act(async () => void editorCloseGuard().then((a) => answers.push(a)));
  await passTime(3020);
  expect(document.body.textContent).toContain('still saving');
  expect(button('Close anyway (unsaved edits will be lost)')).toBeDefined();
  expect(answers).toEqual([]);

  await act(async () => finishWrite());
  await passTime(20);
  expect(answers).toEqual([true]);
  expect(isUp()).toBe(false);
  await waitForPendingEditorSaves();
});

it('waits for a rating that a running move holds back', async () => {
  let endMove = () => {};
  const moving = moveWithEdits(
    ['/p/a.raw'],
    () => new Promise<void>((resolve) => (endMove = resolve)),
    () => ({ '/p/a.raw': '/q/a.raw' }),
  );
  await passTime(10);
  const rate = vi.fn();
  expect(runWhenRead(['/p/a.raw'], (now) => rate(now('/p/a.raw')))).toBe(true);
  await drawPage();
  const answers: boolean[] = [];
  await act(async () => void editorCloseGuard().then((a) => answers.push(a)));
  await passTime(3020);
  expect(document.body.textContent).toContain('still saving');
  expect(answers).toEqual([]);

  await act(async () => endMove());
  await passTime(200);
  await moving;
  expect(rate).toHaveBeenCalledWith('/q/a.raw');
  expect(answers).toEqual([true]);
});

describe('while a move runs, with something that waits for it', () => {
  const PHOTO = { path: '/r/b.raw', isReady: true } as SelectedImage;
  let endMove = () => {};
  let failSave = () => {};
  const edit = (exposure: number) =>
    useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure } as Adjustments });
  const close = async () => {
    const answers: boolean[] = [];
    await act(async () => void editorCloseGuard().then((a) => answers.push(a)));
    return answers;
  };

  beforeEach(async () => {
    mockCommand(
      Invokes.SaveMetadataAndUpdateThumbnail,
      () => new Promise<void>((_, reject) => (failSave = () => reject(new Error('disk full')))),
    );
    const loaded = { ...INITIAL_ADJUSTMENTS };
    markEditorDraftLoaded(PHOTO.path, loaded);
    useEditorStore.setState({ selectedImage: PHOTO, adjustments: loaded });
    markEditorDraftLoaded(PHOTO.path, loaded);
    await drawPage();
    void moveWithEdits(
      ['/p/a.raw'],
      () => new Promise<void>((resolve) => (endMove = resolve)),
      () => ({ '/p/a.raw': '/q/a.raw' }),
    );
    await passTime(10);
  });

  afterEach(async () => {
    await act(async () => failSave());
    useEditorStore.setState({ selectedImage: null });
  });

  it.each(['before', 'after'])('asks when the save of an edit made %s the close request fails', async (when) => {
    runWhenRead(['/p/a.raw'], () => {});
    if (when === 'before') edit(1);
    const answers = await close();
    if (when === 'after') {
      await passTime(20);
      edit(1);
      void debouncedSave(PHOTO.path, useEditorStore.getState().adjustments);
    }
    await passTime(500);
    await act(async () => failSave());
    await passTime(500);
    await act(async () => endMove());
    await passTime(200);
    await act(async () => failSave());
    await passTime(200);
    expect({ answers, asks: isUp() }).toEqual({ answers: [], asks: true });
  });

  it('waits until a keyword given meanwhile is written', async () => {
    const written = vi.fn();
    mockCommand(Invokes.AddKeywordsForPaths, async () => {
      await new Promise((resolve) => setTimeout(resolve, 1000));
      written();
    });
    useLibraryStore.setState({ imageList: [{ path: '/p/a.raw', keywords: [] } as unknown as ImageFile] });
    void toggleKeyword(['sea'], ['/p/a.raw']);
    const answers = await close();
    await passTime(500);
    await act(async () => endMove());
    await passTime(500);
    expect([answers, written.mock.calls.length]).toEqual([[], 0]);
    await passTime(1000);
    expect([answers, written.mock.calls.length]).toEqual([[true], 1]);
  });
});

it('stays when the save fails after all', async () => {
  await drawPage();
  const answers = await ask({ ...OPTIONS, saved: Promise.resolve(false) });

  expect(answers).toEqual([]);
  expect(isUp()).toBe(true);
});

describe('while files are being written', () => {
  const setExport = (status: Status) => act(async () => useProcessStore.getState().setExportState({ status }));
  const setDenoise = (state: { isProcessing: boolean; targetPaths?: string[]; error?: string | null }) =>
    act(async () => useUIStore.getState().setUI((s) => ({ denoiseModalState: { ...s.denoiseModalState, ...state } })));
  const press = (key: string) =>
    act(async () => void document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })));
  const questions = () => document.querySelectorAll('#confirm-modal-title').length;
  let unguard: Array<() => void> = [];

  /** The answers to the close requests so far, in the order in which they came. */
  const closed: boolean[] = [];
  const requestClose = async () => {
    await act(async () => {
      let stays = false;
      void mocks.requestClose!({ preventDefault: () => void (stays = true) }).then(() => closed.push(!stays));
    });
    await passTime(20);
  };

  beforeEach(async () => {
    closed.length = 0;
    void watchWindowClose();
    unguard = [guardWindowClose(unfinishedFilesCloseGuard), guardWindowClose(editorCloseGuard)];
    await drawPage();
  });

  afterEach(async () => {
    unguard.forEach((remove) => remove());
    await setExport(Status.Idle);
    await setDenoise({ isProcessing: false, targetPaths: [], error: null });
    useVideoExportStore.setState({ status: 'idle', errors: [] });
  });

  it('asks during an export, and Enter or Escape keeps the window open', async () => {
    await setExport(Status.Exporting);
    await requestClose();
    expect(document.body.textContent).toContain('An export is still running');
    expect(document.activeElement).toBe(button('Cancel'));

    await press('Enter');
    expect(closed).toEqual([]);
    await press('Escape');
    expect(closed).toEqual([false]);
    expect(useProcessStore.getState().exportState.status).toBe(Status.Exporting);
  });

  it('closes on a click, and by itself once the export is done', async () => {
    await setExport(Status.Exporting);
    await requestClose();
    await act(async () => button('Close anyway (unfinished files will be missing)').click());
    await passTime(400);
    expect(closed).toEqual([true]);

    await requestClose();
    expect(isUp()).toBe(true);
    await setExport(Status.Success);
    await passTime(20);
    expect(closed).toEqual([true, true]);
    expect(isUp()).toBe(false);
  });

  it('withdraws the question but stays open when the export fails', async () => {
    await setExport(Status.Exporting);
    await requestClose();
    await setExport(Status.Error);
    await passTime(20);
    expect(closed).toEqual([false]);
    expect(isUp()).toBe(false);
  });

  it('asks nothing without an export, or for one that is being cancelled', async () => {
    await requestClose();
    await setExport(Status.Cancelling);
    await requestClose();
    expect(closed).toEqual([true, true]);
  });

  it('waits for everything that is running: photos, a video and denoising', async () => {
    await setExport(Status.Exporting);
    await setDenoise({ isProcessing: true, targetPaths: ['/a.dng', '/b.dng'] });
    useVideoExportStore.setState({ status: 'exporting' });
    await requestClose();
    await setExport(Status.Success);
    await act(async () => useVideoExportStore.setState({ status: 'success' }));
    await passTime(20);
    expect(closed).toEqual([]);
    await setDenoise({ isProcessing: false });
    await passTime(20);
    expect(closed).toEqual([true]);
  });

  it('asks for several photos being denoised, not for the preview of one', async () => {
    await setDenoise({ isProcessing: true, targetPaths: ['/a.dng'] });
    await requestClose();
    expect(closed).toEqual([true]);
    await setDenoise({ isProcessing: true, targetPaths: ['/a.dng', '/b.dng'] });
    await requestClose();
    expect(document.body.textContent).toContain('still being denoised');
  });

  it('does not ask again about the export over the question of a later guard', async () => {
    let answer!: (closes: boolean) => void;
    unguard.push(guardWindowClose(() => new Promise((resolve) => (answer = resolve))));
    await setExport(Status.Exporting);
    await requestClose();
    await act(async () => button('Close anyway (unfinished files will be missing)').click());
    await passTime(400);
    await requestClose();
    expect(closed).toEqual([false]);
    expect(isUp()).toBe(false);
    await act(async () => answer(true));
    expect(closed).toEqual([false, true]);
  });

  it('asks about the export and about unsaved edits one after the other, never twice', async () => {
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => Promise.reject(new Error('read-only')));
    const image = { path: '/photos/a.NEF', exif: {}, width: 100, height: 100, isRaw: true, isReady: true };
    useEditorStore.setState({ selectedImage: { ...image, thumbnailUrl: '' }, adjustments: { ...INITIAL_ADJUSTMENTS } });
    useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } });
    await setExport(Status.Exporting);
    await requestClose();
    expect(questions()).toBe(1);
    await requestClose();
    expect(closed).toEqual([false]);
    expect(questions()).toBe(1);
    expect(document.body.textContent).toContain('An export is still running');

    // A click also moves the focus to the button, and the next question must not leave it there.
    button('Close anyway (unfinished files will be missing)').focus();
    await act(async () => button('Close anyway (unfinished files will be missing)').click());
    await passTime(100);
    expect(isUp()).toBe(false);
    for (let step = 0; step < 5; step++) await passTime(100);
    expect(questions()).toBe(1);
    expect(document.body.textContent).toContain('could not be saved');
    expect(document.activeElement).toBe(button('Cancel'));
    await requestClose();
    expect(closed).toEqual([false, false]);
    expect(document.body.textContent).toContain('could not be saved');
    await press('Escape');
    expect(closed).toEqual([false, false, false]);
  });
});
