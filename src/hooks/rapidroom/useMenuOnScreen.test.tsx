// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, onTestFinished, vi } from 'vitest';
import { useMenuOnScreen } from './useMenuOnScreen';

function Menu({ position }: { position: 'absolute' | 'fixed' }) {
  const ref = useMenuOnScreen(true);
  return (
    <div>
      <div ref={ref} data-menu style={{ position }} />
    </div>
  );
}

const styleOf = async (right: number, position: 'absolute' | 'fixed', windowWidth = 1280) => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockImplementation(function (this: HTMLElement) {
    return Math.min(840, parseInt(this.style.maxWidth, 10) || 840);
  });
  vi.stubGlobal('innerWidth', windowWidth);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue({ right, bottom: 200 } as DOMRect);
  vi.stubGlobal('innerHeight', 720);
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(<Menu position={position} />));
  onTestFinished(async () => {
    await act(async () => root.unmount());
    host.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });
  return host.querySelector<HTMLElement>('[data-menu]')!.style;
};

it('moves a menu that would run off the left edge, and lets it scroll at the bottom', async () => {
  const style = await styleOf(723, 'absolute');
  expect(style.marginRight).toBe('-125px');
  expect(style.maxHeight).toBe('504px');
});

it('makes a menu narrower than a window that cannot hold it', async () => {
  const style = await styleOf(643, 'absolute', 800);
  expect(style.maxWidth).toBe('784px');
  // Right edge at 643 + 149 = 792, left edge at 792 - 784 = 8.
  expect(style.marginRight).toBe('-149px');
});

it('leaves a menu with room at its button', async () => {
  expect((await styleOf(1500, 'absolute')).marginRight).toBe('0px');
});

it('leaves the menu of a portrait window to the style sheet', async () => {
  const style = await styleOf(723, 'fixed');
  expect(style.marginRight).toBe('');
  expect(style.maxHeight).toBe('');
});
