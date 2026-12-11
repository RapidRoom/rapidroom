// @vitest-environment jsdom
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import Slider, { SliderDensityScope } from './Slider';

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

describe('Slider value field', () => {
  function Harness({ onSeen }: { onSeen: (values: number[]) => void }) {
    const [values, setValues] = useState([5, 0, 0]);
    onSeen(values);
    const labels = ['One', 'Two', 'Three'];
    return createElement(
      SliderDensityScope,
      { density: 'compact' },
      values.map((value, index) =>
        createElement(Slider, {
          key: labels[index],
          label: labels[index],
          min: -5,
          max: 5,
          step: 0.01,
          resetKey: index === 0 ? 'exposure' : undefined,
          value,
          disabled: index === 1 && disabledMiddle,
          onChange: (event: { target: { value: number | string } }) =>
            setValues((prev) => prev.map((v, i) => (i === index ? Number(event.target.value) : v))),
        }),
      ),
    );
  }

  let disabledMiddle = false;
  let seen: number[] = [];

  const mountHarness = () => {
    seen = [];
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    act(() => {
      root!.render(createElement(Harness, { onSeen: (values: number[]) => (seen = values) }));
    });
  };
  const valueSpans = () => [...container!.querySelectorAll<HTMLElement>('[data-slider-value]')];
  const openField = (index: number) => act(() => valueSpans()[index].click());
  const field = () => document.activeElement as HTMLInputElement;
  const type = (text: string) =>
    act(() => {
      const input = field();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });

  afterEach(() => {
    disabledMiddle = false;
  });

  it('nudges by the step with Up and Down, Shift for big and Ctrl for fine', () => {
    mountHarness();
    openField(0);
    expect(field().tagName).toBe('INPUT');
    press(field(), 'ArrowUp');
    expect(seen[0]).toBe(5);
    press(field(), 'ArrowDown');
    expect(seen[0]).toBe(4.9);
    press(field(), 'ArrowDown', { ctrlKey: true });
    expect(seen[0]).toBe(4.89);
    press(field(), 'ArrowDown', { shiftKey: true });
    expect(seen[0]).toBe(4.67);
  });

  it('commits on Enter and cancels on Escape', () => {
    mountHarness();
    openField(0);
    type('2.5');
    press(field(), 'Enter');
    expect(seen[0]).toBe(2.5);
    expect(container!.querySelector('input[type="text"]')).toBeNull();

    openField(0);
    type('-3');
    expect(seen[0]).toBe(-3);
    press(field(), 'Escape');
    expect(seen[0]).toBe(2.5);
    expect(container!.querySelector('input[type="text"]')).toBeNull();
  });

  it('commits on Tab and opens the next slider field; Shift+Tab goes back', () => {
    mountHarness();
    openField(0);
    type('1');
    const tab = press(field(), 'Tab');
    expect(tab.defaultPrevented).toBe(true);
    expect(seen[0]).toBe(1);
    expect(container!.querySelectorAll('input[type="text"]')).toHaveLength(1);
    expect(field().getAttribute('aria-labelledby')).toBe(container!.querySelectorAll('span[id]')[1].id);
    press(field(), 'Tab');
    expect(field().getAttribute('aria-labelledby')).toBe(container!.querySelectorAll('span[id]')[2].id);
    press(field(), 'Tab', { shiftKey: true });
    press(field(), 'Tab', { shiftKey: true });
    expect(field().getAttribute('aria-labelledby')).toBe(container!.querySelectorAll('span[id]')[0].id);
  });

  it('skips a disabled slider and lets Tab leave the panel at the last one', () => {
    disabledMiddle = true;
    mountHarness();
    openField(0);
    press(field(), 'Tab');
    expect(field().getAttribute('aria-labelledby')).toBe(container!.querySelectorAll('span[id]')[2].id);
    expect(press(field(), 'Tab').defaultPrevented).toBe(false);
  });
});

describe('Slider review fixes', () => {
  it('sums a touchpad’s small pixel deltas into whole steps', () => {
    const { range, row, onChange } = mount();
    act(() => range.focus());
    for (let i = 0; i < 40; i += 1) wheel(row, { deltaY: -3 });
    expect(onChange).toHaveBeenCalledTimes(3);
  });

  it('lets a panel scroll carry on when it slides a focused slider under the pointer', () => {
    const { range, row, onChange } = mount();
    act(() => range.focus());
    wheel(container!);
    wheel(row);
    expect(onChange).not.toHaveBeenCalled();
  });

  it('gives the keys back when the pointer is pressed elsewhere', () => {
    const { range } = mount();
    act(() => range.focus());
    act(() => {
      document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    });
    expect(document.activeElement).not.toBe(range);
  });

  it('keeps the first Escape from also reaching the window shortcuts', () => {
    const { range } = mount();
    act(() => range.focus());
    expect(press(range, 'Escape').defaultPrevented).toBe(true);
  });

  it('writes nothing on Escape when nothing was typed', () => {
    const { row, onChange } = mount({ value: 10 });
    act(() => (row.querySelector('[data-slider-value]') as HTMLElement).click());
    act(() =>
      root!.render(createElement(Slider, { label: 'Slider', min: -100, max: 100, step: 1, value: 20, onChange })),
    );
    press(container!.querySelector('input[type="text"]') as HTMLInputElement, 'Escape');
    expect(onChange).not.toHaveBeenCalled();
  });
});
