// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import Basic from '../../components/adjustments/Basic';
import { useEditorStore } from '../../store/useEditorStore';
import type { AppSettings } from '../../types/settings';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { useClippingPreview } from './useClippingPreview';
import { useInfluencePreview } from './useInfluencePreview';

const translations = vi.hoisted(() => ({ t: (key: string) => key }));
vi.mock('react-i18next', () => ({ useTranslation: () => translations }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

interface HarnessProps {
  tonemapperOverrideEnabled?: boolean;
  includeBrightness?: boolean;
}

const Harness = ({ tonemapperOverrideEnabled = false, includeBrightness = true }: HarnessProps) => {
  useClippingPreview(true);
  useInfluencePreview(true);
  return createElement(Basic, {
    adjustments: INITIAL_ADJUSTMENTS,
    setAdjustments: () => {},
    includeBrightness,
    appSettings: { tonemapperOverrideEnabled } as AppSettings,
  });
};

const mount = (props: HarnessProps = {}) => {
  const parent = document.createElement('div');
  document.body.appendChild(parent);
  const root = createRoot(parent);
  act(() => {
    root.render(createElement(Harness, props));
  });
  return {
    parent,
    unmount: () => {
      act(() => root.unmount());
      parent.remove();
    },
  };
};

const pointer = (type: string, target: EventTarget, init: PointerEventInit = {}) => {
  target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, button: 0, ...init }));
};

const key = (type: 'keydown' | 'keyup', keyName: string, init: KeyboardEventInit = {}) => {
  window.dispatchEvent(new KeyboardEvent(type, { key: keyName, bubbles: true, cancelable: true, ...init }));
};

describe('useClippingPreview with Basic sliders', () => {
  afterEach(() => {
    useEditorStore.setState({
      clippingPreview: null,
      influence: null,
      adjustments: INITIAL_ADJUSTMENTS,
    });
    document.body.innerHTML = '';
  });

  it.each([
    ['default workspace (ToneMapperSwitch)', { tonemapperOverrideEnabled: false, includeBrightness: true }],
    ['Lightroom workspace (override tonemapper)', { tonemapperOverrideEnabled: true, includeBrightness: false }],
  ])('activates highlights/shadows clipping on the 5 tone sliders in %s', (_name, props) => {
    const { parent, unmount } = mount(props);
    const rangeOf = (slider: string) =>
      parent.querySelector<HTMLInputElement>(`input[type="range"][data-clipping-slider="${slider}"]`);

    for (const [slider, mode] of [
      ['exposure', 'highlights'],
      ['highlights', 'highlights'],
      ['whites', 'highlights'],
      ['shadows', 'shadows'],
      ['blacks', 'shadows'],
    ] as const) {
      const input = rangeOf(slider);
      expect(input, `expected range input for ${slider}`).not.toBeNull();

      act(() => pointer('pointerdown', input!, { altKey: true }));
      expect(useEditorStore.getState().clippingPreview).toEqual({
        slider,
        mode,
        label: `adjustments.basic.${slider}`,
      });
      expect(useEditorStore.getState().influence).toBeNull();

      act(() => pointer('pointerup', document.body, { altKey: true }));
      expect(useEditorStore.getState().clippingPreview).toBeNull();
      expect(useEditorStore.getState().influence).toBeNull();
    }

    // Non-clipping sliders (Contrast, and Brightness when present) never trigger clipping preview.
    const unmarkedRanges = [...parent.querySelectorAll<HTMLInputElement>('input[type="range"]')].filter(
      (el) => !el.hasAttribute('data-clipping-preview'),
    );
    expect(unmarkedRanges.length).toBeGreaterThanOrEqual(1);
    for (const range of unmarkedRanges) {
      act(() => pointer('pointerdown', range, { altKey: true }));
      expect(useEditorStore.getState().clippingPreview).toBeNull();
      act(() => pointer('pointerup', document.body, { altKey: true }));
    }

    // Preview-only: adjustments.showClipping must remain false.
    expect(useEditorStore.getState().adjustments.showClipping).toBe(false);
    unmount();
  });

  it('supports drag-then-Alt, releasing Alt mid-drag, blur cancel, and keeps hover affected-areas working', () => {
    const { parent, unmount } = mount();
    const highlights = parent.querySelector<HTMLInputElement>(
      'input[type="range"][data-clipping-slider="highlights"]',
    )!;

    // Hover + Alt (no drag) still triggers affected-area preview, not clipping preview.
    act(() => pointer('pointermove', highlights, { altKey: false }));
    act(() => key('keydown', 'Alt', { altKey: true }));
    expect(useEditorStore.getState().influence).toEqual({
      kind: 'tone',
      index: 0,
      label: 'adjustments.basic.highlights',
    });
    expect(useEditorStore.getState().clippingPreview).toBeNull();

    // Pressing down while Alt is held switches cleanly to clipping preview and clears influence.
    act(() => pointer('pointerdown', highlights, { altKey: true }));
    expect(useEditorStore.getState().clippingPreview?.mode).toBe('highlights');
    expect(useEditorStore.getState().influence).toBeNull();

    // Releasing Alt mid-drag returns to normal view while drag continues.
    act(() => key('keyup', 'Alt', { altKey: false }));
    expect(useEditorStore.getState().clippingPreview).toBeNull();
    expect(useEditorStore.getState().influence).toBeNull();

    // Pressing Alt again mid-drag re-enables clipping preview (Linux WM drag-then-Alt path).
    act(() => key('keydown', 'Alt', { altKey: true }));
    expect(useEditorStore.getState().clippingPreview?.mode).toBe('highlights');

    // Window blur cancels everything back to normal view.
    act(() => window.dispatchEvent(new Event('blur')));
    expect(useEditorStore.getState().clippingPreview).toBeNull();
    expect(useEditorStore.getState().influence).toBeNull();

    // Ctrl+Alt and Meta+Alt do not activate clipping preview.
    act(() => pointer('pointerdown', highlights, { altKey: true, ctrlKey: true }));
    expect(useEditorStore.getState().clippingPreview).toBeNull();
    act(() => pointer('pointerup', highlights, { altKey: true, ctrlKey: true }));

    act(() => pointer('pointerdown', highlights, { altKey: true, metaKey: true }));
    expect(useEditorStore.getState().clippingPreview).toBeNull();
    act(() => pointer('pointerup', highlights, { altKey: true, metaKey: true }));

    unmount();
  });
});
