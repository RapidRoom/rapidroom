// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, expect, it, vi } from 'vitest';
import AppNotifications from '../../components/ui/AppNotifications';
import { offerLibraryUndo, recordLibraryChange, useLibraryHistory } from '../libraryUndo';

vi.mock('i18next', () => ({ default: { t: (key: string) => key.split('.').at(-1) } }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const host = document.createElement('div');
const root = createRoot(host);
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.useRealTimers();
});

const wait = () => act(async () => void (await vi.advanceTimersByTimeAsync(300)));
const messages = () => [...host.querySelectorAll('.Toastify__toast')];
const click = (name: string) =>
  act(async () => {
    const buttons = [...messages().at(-1)!.querySelectorAll('button')];
    buttons.find((button) => button.textContent === name)!.click();
  });
/** jsdom plays no animation: a message that closes stays until this. */
const endSlides = async () => {
  await act(async () => messages().forEach((message) => message.dispatchEvent(new Event('animationend'))));
  await wait();
  await wait();
};

it('says what an Undo and a Redo from the message did', async () => {
  vi.useFakeTimers();
  document.body.append(host);
  await act(async () => root.render(<AppNotifications isLightTheme={false} />));
  const change = { label: 'Import', undo: async () => true, redo: async () => true };
  recordLibraryChange(change, 1);
  await act(async () => offerLibraryUndo(change, 'Imported'));
  await wait();
  await endSlides();

  await click('undo');
  await wait();
  await endSlides();
  expect(messages().map((message) => message.textContent)).toEqual(['undoneredo']);
  expect(useLibraryHistory.getState().future).toHaveLength(1);

  await click('redo');
  await wait();
  await endSlides();
  expect(messages().map((message) => message.textContent)).toEqual(['redoneundo']);
  toast.dismiss();
});
