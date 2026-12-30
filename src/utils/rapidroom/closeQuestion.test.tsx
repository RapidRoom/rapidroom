// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import '../../i18n';
import ConfirmModal from '../../components/modals/ConfirmModal';
import { debouncedSave, editorCloseGuard, waitForPendingEditorSaves } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { mockCommand } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { askBeforeClose, isAskingBeforeClose } from './closeQuestion';

const mocks = vi.hoisted(() => ({ ask: vi.fn(async () => true), unminimize: vi.fn(), setFocus: vi.fn() }));
vi.mock('@tauri-apps/plugin-dialog', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tauri-apps/plugin-dialog')>()),
  ask: mocks.ask,
}));
vi.mock('@tauri-apps/api/window', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tauri-apps/api/window')>()),
  getCurrentWindow: () => ({ unminimize: mocks.unminimize, setFocus: mocks.setFocus }),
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

it('stays when the save fails after all', async () => {
  await drawPage();
  const answers = await ask({ ...OPTIONS, saved: Promise.resolve(false) });

  expect(answers).toEqual([]);
  expect(isUp()).toBe(true);
});
