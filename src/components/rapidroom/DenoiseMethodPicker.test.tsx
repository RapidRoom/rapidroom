// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import DenoiseMethodPicker from './DenoiseMethodPicker';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
let host: HTMLDivElement;
let root: Root;

function Picker() {
  const [value, setValue] = useState('Best');
  const method = (name: string, more = false) => ({ value: name, label: name, description: '', more });
  return (
    <DenoiseMethodPicker
      label="Method"
      methods={[method('Best'), method('Fast'), method('NIND', true), method('BM3D', true)]}
      value={value}
      onChange={setValue}
    />
  );
}

beforeEach(async () => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<Picker />));
});
afterEach(async () => {
  vi.restoreAllMocks();
  await act(async () => root.unmount());
  host.remove();
});

const trigger = () => host.querySelector('button')!;
const menu = () => document.querySelector<HTMLElement>('[data-dropdown-menu]')!;
const press = (key: string) =>
  act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });
const click = (target: Element | null) => act(async () => (target as HTMLElement).click());
const focused = () => document.activeElement!.textContent;

it('is used with the arrow keys, like the list of the system it replaced', async () => {
  await click(trigger());
  await press('ArrowDown');
  expect(focused()).toBe('Fast');
  await press('ArrowDown');
  expect(focused()).toBe('modals.denoise.moreMethods');
  await click(document.activeElement);
  await press('ArrowUp');
  expect(focused()).toBe('BM3D');
  await click(document.activeElement);
  expect(trigger().textContent).toBe('BM3D');
  expect(document.activeElement).toBe(trigger());
});

it('finds a method by its name while More methods is closed', async () => {
  await click(trigger());
  await press('n');
  expect([...menu().querySelectorAll('[role="option"]')].map((o) => o.textContent)).toEqual(['NIND']);
  await press('Enter');
  expect(trigger().textContent).toBe('NIND');
});

it('keeps Fewer methods inside a low window', async () => {
  vi.spyOn(window, 'innerHeight', 'get').mockReturnValue(600);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(184, 212, 432, 38));
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(420);
  await click(trigger());
  expect(menu().style.top).toBe('258px');
  expect(menu().style.maxHeight).toBe('334px');
});
