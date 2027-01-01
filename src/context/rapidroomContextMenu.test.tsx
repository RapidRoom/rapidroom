// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../store/useLibraryStore';
import { startSwap } from '../test/renames';
import type { ImageFile } from '../types/library';
import { ContextMenuProvider, useContextMenu } from './ContextMenuContext';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));

let root: Root;
let node: HTMLDivElement;
let show: (x: number, y: number, options: Array<{ label: string }>) => void;
let menuHeight: number;

function Harness() {
  show = useContextMenu().showContextMenu;
  return null;
}

beforeEach(async () => {
  vi.stubGlobal('innerWidth', 1280);
  vi.stubGlobal('innerHeight', 720);
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(280);
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(() => menuHeight);
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () =>
    root.render(
      <ContextMenuProvider>
        <Harness />
      </ContextMenuProvider>,
    ),
  );
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const open = async (y: number, items: number) => {
  await act(async () =>
    show(
      700,
      y,
      Array.from({ length: items }, (_, index) => ({ label: `${index}` })),
    ),
  );
  // The menu before it may still be fading out.
  const menu = [...node.querySelectorAll<HTMLElement>('[role="menu"]')].at(-1)!;
  return { top: parseFloat(menu.parentElement!.style.top), className: menu.className };
};

it('starts a menu taller than the window inside it and lets it scroll', async () => {
  // 29 items are estimated at 1176 px and drawn 700 px high once the height is limited.
  menuHeight = 700;
  const menu = await open(380, 29);
  expect(menu.top).toBe(10);
  expect(menu.className).toContain('max-h-[calc(100vh-20px)]');
  expect(menu.className).toContain('overflow-y-auto');
});

it('moves a menu up only as far as its real height needs', async () => {
  menuHeight = 300;
  expect((await open(200, 17)).top).toBe(200);
  expect((await open(600, 17)).top).toBe(410);
});

it('closes when photos get new names, as its entries still have the old ones', async () => {
  menuHeight = 300;
  const end = startSwap('/a.jpg', '/b.jpg');
  useLibraryStore.setState({ imageList: ['/a.jpg', '/b.jpg'].map((path) => ({ path }) as ImageFile) });
  await open(200, 3);
  await act(async () => end());
  await vi.waitFor(() => expect(node.querySelector('[role="menu"]')).toBeNull());
});

it('stays open when photos elsewhere get new names', async () => {
  menuHeight = 300;
  const end = startSwap('/other/a.jpg', '/other/b.jpg');
  useLibraryStore.setState({ imageList: [{ path: '/a.jpg' } as ImageFile] });
  await open(200, 3);
  await act(async () => end());
  await new Promise((resume) => setTimeout(resume, 300));
  expect(node.querySelector('[role="menu"]')).not.toBeNull();
});
