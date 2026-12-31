// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeAll, expect, it, vi } from 'vitest';
import { SliderAutoContext } from '../../context/SliderAutoContext';
import Slider from './Slider';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
});

let root: Root | null = null;
let container: HTMLDivElement | null = null;

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
});

function mount(resetKey: string) {
  const onChange = vi.fn();
  const setAuto = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  const slider = createElement(Slider, { label: 'Name', resetKey, min: -100, max: 100, step: 1, value: 30, onChange });
  const value = (key: string) => (key === 'whites' ? () => setAuto(key) : undefined);
  act(() => root!.render(createElement(SliderAutoContext.Provider, { value }, slider)));
  const label = [...container.querySelectorAll('span')].find((span) => span.textContent === 'Name')!;
  return { label, onChange, setAuto };
}

// What a browser sends for a double click.
const doubleClick = (target: Element, shiftKey: boolean) =>
  act(() => {
    for (const type of ['click', 'click', 'dblclick'])
      target.dispatchEvent(new MouseEvent(type, { bubbles: true, shiftKey }));
  });

it('sets the slider to its Auto value with Shift+double-click, without resetting it on the way', () => {
  const { label, onChange, setAuto } = mount('whites');
  doubleClick(label, true);
  expect(setAuto).toHaveBeenCalledExactlyOnceWith('whites');
  expect(onChange).not.toHaveBeenCalled();
});

it('still resets without Shift, and where Auto has no value', () => {
  const plain = mount('whites');
  doubleClick(plain.label, false);
  expect(plain.setAuto).not.toHaveBeenCalled();
  expect(plain.onChange).toHaveBeenLastCalledWith({ target: { value: 0 } });
  act(() => root?.unmount());
  container?.remove();

  const other = mount('brightness');
  doubleClick(other.label, true);
  expect(other.setAuto).not.toHaveBeenCalled();
  expect(other.onChange).toHaveBeenLastCalledWith({ target: { value: 0 } });
});

it('says Auto instead of Reset while Shift is held', () => {
  const { label } = mount('whites');
  act(() => {
    label.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }));
  });
  expect(container!.textContent).toContain('ui.slider.reset');
  act(() => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift', shiftKey: true }));
  });
  expect(container!.textContent).toContain('ui.slider.auto');
  act(() => {
    window.dispatchEvent(new KeyboardEvent('keyup', { key: 'Shift' }));
  });
  expect(container!.textContent).toContain('ui.slider.reset');
});
