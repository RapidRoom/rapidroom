// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useInfluencePreview } from './useInfluencePreview';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const Probe = () => {
  useInfluencePreview(true);
  return null;
};

const mount = () => {
  const parent = document.createElement('div');
  document.body.appendChild(parent);
  const root = createRoot(parent);
  act(() => {
    root.render(createElement(Probe));
  });
  return () => {
    act(() => root.unmount());
    parent.remove();
  };
};

const pointer = (type: string, target: HTMLElement, init: PointerEventInit) => {
  target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, ...init }));
};

describe('useInfluencePreview', () => {
  afterEach(() => {
    useEditorStore.setState({ influence: null });
    document.body.innerHTML = '';
  });

  it('shows the marked control while Alt is held, and not for Ctrl+Alt or an unmarked target', () => {
    document.body.innerHTML =
      '<div id="whites" data-influence="tone:2" data-influence-label="Whites"></div><div id="plain"></div>';
    const whites = document.getElementById('whites')!;
    const plain = document.getElementById('plain')!;
    const unmount = mount();

    act(() => pointer('pointermove', whites, { altKey: false }));
    expect(useEditorStore.getState().influence).toBeNull();

    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Alt', altKey: true, bubbles: true, cancelable: true }));
    });
    expect(useEditorStore.getState().influence).toEqual({ kind: 'tone', index: 2, label: 'Whites' });

    act(() => pointer('pointerdown', whites, { altKey: true }));
    act(() => pointer('pointermove', plain, { altKey: true }));
    expect(useEditorStore.getState().influence?.label).toBe('Whites');

    act(() => pointer('pointerup', plain, { altKey: true }));
    expect(useEditorStore.getState().influence).toBeNull();

    act(() => pointer('pointermove', whites, { altKey: true, ctrlKey: true }));
    expect(useEditorStore.getState().influence).toBeNull();

    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Alt', altKey: true, bubbles: true, cancelable: true }));
    });
    expect(useEditorStore.getState().influence?.index).toBe(2);
    act(() => window.dispatchEvent(new Event('blur')));
    expect(useEditorStore.getState().influence).toBeNull();

    unmount();
    expect(useEditorStore.getState().influence).toBeNull();
  });
});
