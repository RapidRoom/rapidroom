// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Dropdown from './Dropdown';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ROW = 48;
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  // Before the first drawing, a row that is skipped counts with the height given for it.
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
    const rows = [...this.querySelectorAll('[role=option]')];
    const height = rows.reduce((sum, row) => sum + (row.className.includes('content-visibility') ? 20 : ROW), 14);
    return Math.min(height, 320, parseFloat(this.style.maxHeight) || Infinity);
  });
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

/** Opens a list of `rows` whose button stands `above` from the top and `below` from the bottom of the window. */
const open = async (rows: number, above: number, below: number) => {
  vi.stubGlobal('innerHeight', above + 40 + below);
  const box = { left: 0, right: 200, width: 200, top: above, bottom: above + 40, height: 40 };
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(box as DOMRect);
  const options = Array.from({ length: rows }, (_, value) => ({ value, label: `Method ${value}`, description: 'For' }));
  await act(async () => root.render(<Dropdown options={options} value={0} onChange={() => {}} />));
  await act(async () => host.querySelector('button')!.click());
  const { top, bottom, maxHeight } = document.querySelector<HTMLElement>('[data-dropdown-menu]')!.style;
  return { top, bottom, maxHeight };
};

it('a list near the lower edge opens upwards with the height that its rows really have (#1424)', async () => {
  expect(await open(5, 700, 200)).toEqual({ top: '', bottom: '248px', maxHeight: '684px' });
});

it('a list with enough room below opens downwards', async () => {
  expect(await open(5, 100, 300)).toEqual({ top: '148px', bottom: '', maxHeight: '284px' });
});

it('a list that fits neither above nor below stays in the window, on the side with more room', async () => {
  expect(await open(6, 280, 240)).toMatchObject({ bottom: '288px', maxHeight: '264px' });
});

it('a long list still skips the rows out of view', async () => {
  expect(await open(300, 700, 200)).toMatchObject({ bottom: '248px' });
  expect(document.querySelector('[role=option]')!.className).toContain('content-visibility');
});

it('stays as it is while its own rows scroll, and follows its button when something else does', async () => {
  await open(6, 280, 240);
  const menu = document.querySelector<HTMLElement>('[data-dropdown-menu]')!;
  vi.stubGlobal('innerHeight', 540);
  await act(async () => menu.querySelector('[role=option]')!.parentElement!.dispatchEvent(new Event('scroll')));
  expect(menu.style.bottom).toBe('288px');
  await act(async () => document.dispatchEvent(new Event('scroll')));
  expect(menu.style.bottom).toBe('268px');
});

it('a list opens upwards when it would only fit below without its distance to the edge', async () => {
  // 5 rows are 254 high; with 8 above and 8 below they need 270.
  expect(await open(5, 700, 264)).toMatchObject({ top: '' });
});
