// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import CollapsibleSection from '../ui/CollapsibleSection';
import SectionResetButton from './SectionResetButton';
import { useEditorStore } from '../../store/useEditorStore';
import { ADJUSTMENT_SECTIONS, INITIAL_ADJUSTMENTS } from '../../utils/adjustments';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

let root: Root;
let container: HTMLDivElement;
const initial = useEditorStore.getState();

const renderSection = (onReset = vi.fn(), onToggle = vi.fn(), compact = false) =>
  act(() => {
    root.render(
      createElement(CollapsibleSection, {
        actions: createElement(SectionResetButton, { keys: ADJUSTMENT_SECTIONS.basic, section: 'Basic', onReset }),
        isContentVisible: true,
        isOpen: false,
        onToggle,
        compact,
        title: 'Basic',
        children: null,
      }),
    );
  });

const button = () => container.querySelector<HTMLButtonElement>('[data-section-reset]')!;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  useEditorStore.setState({ adjustments: INITIAL_ADJUSTMENTS, imageDefaults: null, selectedImage: null });
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  useEditorStore.setState(initial);
});

describe('SectionResetButton', () => {
  it('keeps its space but hides while the section is at its defaults', () => {
    renderSection();
    expect(button().classList.contains('invisible')).toBe(true);
    expect(button().disabled).toBe(true);
  });

  it('shows once a value differs and resets without folding the section', () => {
    const onReset = vi.fn();
    const onToggle = vi.fn();
    renderSection(onReset, onToggle);
    act(() => useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } }));
    expect(button().classList.contains('invisible')).toBe(false);
    act(() => button().click());
    expect(onReset).toHaveBeenCalledTimes(1);
    expect(onToggle).not.toHaveBeenCalled();
  });

  it('keeps Enter for itself in a compact header that folds on Enter', () => {
    const onToggle = vi.fn();
    renderSection(vi.fn(), onToggle, true);
    act(() => useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } }));
    const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
    act(() => {
      button().dispatchEvent(event);
    });
    expect(onToggle).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it('stays hidden on an older sidecar whose only difference is the exposure-policy markers', () => {
    renderSection();
    act(() =>
      useEditorStore.setState({
        adjustments: { ...INITIAL_ADJUSTMENTS, baselineExposure: false, cameraExposureCompensation: false },
      }),
    );
    expect(button().classList.contains('invisible')).toBe(true);
  });
});
