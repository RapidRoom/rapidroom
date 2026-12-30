// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ConfirmModal from './ConfirmModal';

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let node: HTMLDivElement, root: Root;
const onConfirm = vi.fn();
const onSecondary = vi.fn();
const onClose = vi.fn();

const open = async (defaultToSecondary: boolean, confirmOnEnter?: boolean, isOpen = true) => {
  await act(async () => {
    root.render(
      <ConfirmModal
        confirmOnEnter={confirmOnEnter}
        confirmText="Delete files"
        defaultToSecondary={defaultToSecondary}
        isOpen={isOpen}
        onClose={onClose}
        onConfirm={onConfirm}
        onSecondary={onSecondary}
        secondaryText="Remove from album"
        title="Confirm Delete"
      />,
    );
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
};
const button = (label: string) => [...document.querySelectorAll('button')].find((b) => b.textContent === label)!;
const enterOn = (element: Element) =>
  act(async () => {
    element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });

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

it('Enter on a focused secondary or cancel button never confirms (the destructive) action', async () => {
  await open(false);
  await enterOn(button('Remove from album'));
  await enterOn(button('modals.confirm.cancel'));
  expect(onConfirm).not.toHaveBeenCalled();
});

it('with defaultToSecondary the safe button has focus and Enter chooses it', async () => {
  await open(true);
  expect(document.activeElement).toBe(button('Remove from album'));
  await enterOn(document.activeElement!);
  expect(onSecondary).toHaveBeenCalledTimes(1);
  expect(onConfirm).not.toHaveBeenCalled();
});

it('without it Enter still confirms, as before', async () => {
  await open(false);
  expect(document.activeElement).toBe(button('Delete files'));
  await enterOn(document.activeElement!);
  expect(onConfirm).toHaveBeenCalledTimes(1);
});

// jsdom presses no button by itself. A browser does, unless the keydown was prevented.
const pressEnter = (repeat = false) =>
  act(async () => {
    const target = document.activeElement!;
    const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, repeat });
    if (target.dispatchEvent(event) && target instanceof HTMLButtonElement) target.click();
  });

it('a second or held Enter does not confirm a dialog that asks for a click', async () => {
  await open(false);
  expect(document.activeElement).toBe(button('Delete files'));
  await open(false, false);
  expect(document.activeElement).toBe(button('modals.confirm.cancel'));
  await pressEnter(true);
  expect(onClose).not.toHaveBeenCalled();
  await pressEnter();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(onConfirm).not.toHaveBeenCalled();
  button('Delete files').focus();
  await pressEnter();
  expect(onConfirm).toHaveBeenCalledTimes(1);
});

it('a dialog that is fading out confirms nothing', async () => {
  await open(false);
  await open(false, undefined, false);
  await act(async () => button('Delete files').click());
  await act(async () => button('Remove from album').click());
  expect(onConfirm).not.toHaveBeenCalled();
  expect(onSecondary).not.toHaveBeenCalled();
});
