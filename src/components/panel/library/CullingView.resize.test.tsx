// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import CullingView from './CullingView';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-window', () => ({ List: () => null, useListCallbackRef: () => [null, () => {}] }));
vi.mock('../../../hooks/useLibraryActions', () => ({ useLibraryActions: () => ({}) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('the photo list can be made wider while a panel is open to the right of it', async () => {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  await act(async () =>
    root.render(<CullingView imageList={[]} multiSelectedPaths={[]} activePath={null} imageRatings={{}} />),
  );
  const handle = host.querySelector<HTMLElement>('.cursor-col-resize')!;
  const list = handle.parentElement!;
  expect(list.style.width).toBe('224px');
  // The window ends at 1500, the list at 1000: the panels take the rest.
  vi.stubGlobal('innerWidth', 1500);
  vi.spyOn(list, 'getBoundingClientRect').mockReturnValue({ left: 776, right: 1000 } as DOMRect);
  await act(async () => handle.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: 776 })));
  await act(async () => document.dispatchEvent(new MouseEvent('mousemove', { clientX: 700 })));
  expect(list.style.width).toBe('300px');
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});
