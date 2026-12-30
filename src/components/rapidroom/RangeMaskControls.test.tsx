// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import '../../i18n';
import { Mask, type MaskParameters, type SubMask } from '../../types/masks';
import RangeMaskControls from './RangeMaskControls';

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

const show = (type: Mask, parameters: MaskParameters) => {
  const onChange = vi.fn();
  const onRemoveSample = vi.fn();
  const subMask = { type, parameters: { rangeVersion: 2, ...parameters } } as SubMask;
  act(() => root.render(<RangeMaskControls {...{ subMask, onChange, onRemoveSample }} />));
  return { onChange, onRemoveSample };
};

it('removes the sample that is clicked', () => {
  const samples: MaskParameters['samples'] = [
    { x: 1, y: 1, reference: [80, 120, 200] },
    { x: 2, y: 2, reference: null },
  ];
  const { onRemoveSample } = show(Mask.Color, { samples });
  const buttons = host.querySelectorAll('button');
  expect(buttons).toHaveLength(2);
  act(() => buttons[1].click());
  expect(onRemoveSample).toHaveBeenCalledWith(1);
});

it('shows a brightness bar that resets to every tone', () => {
  const { onChange } = show(Mask.Luminance, { minLuminance: 40, maxLuminance: 60, minFade: 5, maxFade: 5 });
  act(() => host.querySelector<HTMLElement>('.cursor-pointer')?.click());
  expect(onChange).toHaveBeenCalledWith({ minLuminance: 0, maxLuminance: 100, minFade: 0, maxFade: 0 });
});
