// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import Slider from './Slider';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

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
  root = null;
  container = null;
});

interface MountOptions {
  resetKey?: string;
  min?: number;
  max?: number;
  step?: number;
  value?: number;
}

function mount({ resetKey, min = -100, max = 100, step = 1, value = 0 }: MountOptions = {}) {
  const onChange = vi.fn();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => {
    root!.render(createElement(Slider, { label: 'Slider', resetKey, min, max, step, value, onChange }));
  });
  const range = container.querySelector('input[type="range"]') as HTMLInputElement;
  const row = container.firstElementChild as HTMLElement;
  const last = () => onChange.mock.calls.at(-1)?.[0]?.target.value as number | undefined;
  return { range, row, onChange, last };
}

function wheel(row: HTMLElement, init: WheelEventInit = {}) {
  const event = new WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY: -100, ...init });
  act(() => {
    row.dispatchEvent(event);
  });
  return event;
}

const press = (el: HTMLElement, key: string, init: KeyboardEventInit = {}) => {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => {
    el.dispatchEvent(event);
  });
  return event;
};

describe('Slider wheel', () => {
  it('leaves an unfocused slider alone without Shift, so the panel still scrolls', () => {
    const { row, onChange } = mount();
    const event = wheel(row);
    expect(onChange).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it('moves an unfocused slider with Shift+wheel', () => {
    const { row, last } = mount();
    const event = wheel(row, { shiftKey: true });
    expect(last()).toBe(1);
    expect(event.defaultPrevented).toBe(true);
  });

  it('takes the plain wheel once a click has focused it, until the pointer leaves', () => {
    const { range, row, last, onChange } = mount();
    act(() => {
      range.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, clientX: 100 }));
      window.dispatchEvent(new MouseEvent('mouseup'));
    });
    onChange.mockClear();
    wheel(row);
    expect(last()).toBe(1);
    act(() => {
      row.dispatchEvent(new MouseEvent('mouseleave'));
    });
    onChange.mockClear();
    wheel(row);
    expect(onChange).not.toHaveBeenCalled();
  });

  it('takes the plain wheel while it has keyboard focus', () => {
    const { range, row, last } = mount();
    act(() => range.focus());
    wheel(row, { deltaY: 100 });
    expect(last()).toBe(-1);
  });

  it('makes Ctrl+wheel the fine step, and Exposure moves 0.1 EV', () => {
    const exposure = mount({ resetKey: 'exposure', min: -5, max: 5, step: 0.01 });
    wheel(exposure.row, { shiftKey: true });
    expect(exposure.last()).toBe(0.1);
    act(() => exposure.range.focus());
    wheel(exposure.row, { ctrlKey: true });
    expect(exposure.last()).toBe(0.01);
  });
});

describe('Slider arrow keys', () => {
  it('steps by the normal, big and fine step with the modifiers', () => {
    const { range, last } = mount({ resetKey: 'exposure', min: -5, max: 5, step: 0.01 });
    press(range, 'ArrowUp');
    expect(last()).toBe(0.1);
    press(range, 'ArrowRight', { shiftKey: true });
    expect(last()).toBe(0.33);
    press(range, 'ArrowDown', { ctrlKey: true });
    expect(last()).toBe(-0.01);
  });

  it('moves a ±100 slider by 1 and 10', () => {
    const { range, last } = mount({ value: 5 });
    press(range, 'ArrowLeft');
    expect(last()).toBe(4);
    press(range, 'ArrowUp', { shiftKey: true });
    expect(last()).toBe(15);
  });

  it('keeps other keys for the window and gives them back on Escape', () => {
    const { range, onChange } = mount();
    const event = press(range, 'z');
    expect(event.defaultPrevented).toBe(false);
    expect(onChange).not.toHaveBeenCalled();
    act(() => range.focus());
    press(range, 'Escape');
    expect(document.activeElement).not.toBe(range);
  });
});
