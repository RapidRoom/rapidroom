// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import Dropdown from '../ui/Dropdown';
import LibraryModalFrame from './LibraryModalFrame';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('Escape in an open list closes the list, the next one the window', async () => {
  const onClose = vi.fn();
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  await act(async () =>
    root.render(
      <LibraryModalFrame isOpen onClose={onClose} title="Smart Album" footer={null}>
        <Dropdown options={[{ label: 'Rating', value: 'rating' }]} value="rating" onChange={() => {}} />
      </LibraryModalFrame>,
    ),
  );
  const trigger = document.querySelector<HTMLElement>('[aria-haspopup="listbox"]')!;
  const escape = () =>
    act(async () =>
      (document.activeElement ?? document.body).dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
      ),
    );
  await act(async () => trigger.click());
  expect(trigger.getAttribute('aria-expanded')).toBe('true');
  await escape();
  expect(trigger.getAttribute('aria-expanded')).toBe('false');
  expect(onClose).not.toHaveBeenCalled();
  await escape();
  expect(onClose).toHaveBeenCalledOnce();
  await act(async () => root.unmount());
  host.remove();
});
