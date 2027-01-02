// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import DeleteChoicesModal from './DeleteChoicesModal';
import type { DeleteChoicePlan } from '../../utils/deleteChoices';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: { count?: number }) => (options?.count === undefined ? key : `${key}:${options.count}`),
  }),
}));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const choices: Array<DeleteChoicePlan> = [
  { choice: 'selected', available: true, files: ['/p/IMG.JPG', '/p/IMG.JPG.xmp'], kept: [] },
  {
    choice: 'wholeShot',
    available: true,
    files: ['/p/Export/IMG-web.jpg', '/p/IMG.ARW', '/p/IMG.JPG', '/p/IMG.JPG.xmp', '/p/IMG.xmp'],
    kept: [],
  },
  { choice: 'rawOnly', available: true, files: ['/p/IMG.ARW', '/p/IMG.xmp'], kept: ['/p/IMG.JPG'] },
  { choice: 'derivativesOnly', available: false, files: [], kept: [] },
];

let node: HTMLDivElement, root: Root;
const onConfirm = vi.fn();
const onClose = vi.fn();

const open = async (isPair = false) => {
  await act(async () => {
    root.render(
      <DeleteChoicesModal choices={choices} isOpen isPair={isPair} onClose={onClose} onConfirm={onConfirm} />,
    );
  });
};
const button = (label: string) => [...document.querySelectorAll('button')].find((b) => b.textContent === label)!;
const deleteButton = () =>
  [...document.querySelectorAll('button')].find((b) => b.textContent?.startsWith('deleteChoices.confirm'))!;
const radio = (value: string) => document.querySelector<HTMLInputElement>(`input[value="${value}"]`)!;
const listed = () =>
  [...document.querySelectorAll('[data-testid="delete-choices-files"] li')].map((li) => li.getAttribute('title'));
/** Dispatches Enter; resolves to false when the default action (a button's click) was prevented. */
const enterOn = async (element: Element) => {
  let allowed = true;
  await act(async () => {
    allowed = element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  return allowed;
};

beforeEach(() => {
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  vi.clearAllMocks();
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
});

it('opens on "this file only" with Cancel focused, listing exactly the planned files', async () => {
  await open();
  expect(radio('selected').checked).toBe(true);
  expect(document.activeElement).toBe(button('modals.confirm.cancel'));
  expect(listed()).toEqual(['/p/IMG.JPG', '/p/IMG.JPG.xmp']);
  expect(document.querySelector('[data-testid="delete-choices-count"]')?.textContent).toBe('deleteChoices.files:2');
  expect(radio('derivativesOnly').disabled).toBe(true);
});

it('Enter never presses the delete button, wherever the focus is', async () => {
  await open();
  await act(async () => radio('wholeShot').click());
  deleteButton().focus();
  // In the app Enter on a focused button clicks it; the dialog prevents that default.
  expect(await enterOn(deleteButton())).toBe(false);
  await enterOn(radio('wholeShot'));
  await enterOn(document.querySelector('[role="radiogroup"]')!);
  expect(onConfirm).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
  await enterOn(button('modals.confirm.cancel'));
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(onConfirm).not.toHaveBeenCalled();
});

it('switching the choice shows its list and what stays, and a click confirms with that list', async () => {
  await open();
  await act(async () => radio('rawOnly').click());
  expect(listed()).toEqual(['/p/IMG.ARW', '/p/IMG.xmp']);
  expect(document.querySelector('[data-testid="delete-choices-kept"]')?.textContent).toContain('IMG.JPG');
  await act(async () => deleteButton().click());
  expect(onConfirm).toHaveBeenCalledWith('rawOnly', ['/p/IMG.ARW', '/p/IMG.xmp']);
});

it('does not say "this file only" for the files of a photo that is shown as one (#1371)', async () => {
  await open(true);
  const text = () => radio('selected').closest('label')?.textContent;
  expect(text()).toBe('deleteChoices.choice.pairdeleteChoices.hint.pair');
  await open();
  expect(text()).toBe('deleteChoices.choice.selecteddeleteChoices.hint.selected');
});
