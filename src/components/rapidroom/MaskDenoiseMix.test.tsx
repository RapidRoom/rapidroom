// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import '../../i18n';
import { useEditorStore } from '../../store/useEditorStore';
import { DenoiseMethod, INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import MaskDenoiseMix from './MaskDenoiseMix';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  useEditorStore.setState({ adjustments: INITIAL_ADJUSTMENTS });
});

const show = (adjustments: Partial<Adjustments>) => {
  useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, ...adjustments } });
  act(() => root.render(<MaskDenoiseMix value={-40} onChange={vi.fn()} />));
  return container.querySelector<HTMLInputElement>('input[type="range"]');
};

it('says how to turn AI Denoise on instead of showing a slider that does nothing', () => {
  expect(show({ aiDenoiseEnabled: true, activeTools: { noiseReduction: false } })).toBeNull();
  expect(show({ aiDenoiseEnabled: false })).toBeNull();
  expect(container.textContent).toContain('turn it on for the photo first');
});

it('offers both directions once the photo is denoised, named after its method', () => {
  const slider = show({ aiDenoiseEnabled: true, aiDenoiseMethod: DenoiseMethod.Bm3d });
  expect([slider?.min, slider?.max, slider?.value]).toEqual(['-100', '100', '-40']);
  expect(container.textContent).toContain('Classic Denoise');
});
