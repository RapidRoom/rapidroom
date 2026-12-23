// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import Slider from '../ui/Slider';
import Button from '../ui/Button';
import CollapsibleSection from '../ui/CollapsibleSection';
import { useApplyClassicLook } from '../../hooks/rapidroom/useClassicLook';
import { useUIStore } from '../../store/useUIStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { THEMES } from '../../utils/themes';
import { Theme, type AppSettings } from '../../types/settings';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
});

const initial = useSettingsStore.getState();
const initialUI = useUIStore.getState();
let root: Root;
let container: HTMLDivElement;

function Look() {
  useApplyClassicLook();
  return null;
}

const resetButton = () => [...container.querySelectorAll('button')].find((b) => b.textContent === 'Reset')!;

function mount(preset: AppSettings['workspacePreset']) {
  useSettingsStore.setState({ appSettings: { ...initial.appSettings, workspacePreset: preset } as AppSettings });
  act(() => {
    root.render(
      createElement(
        'div',
        null,
        createElement(Look),
        createElement(Slider, { label: 'Exposure', min: -5, max: 5, step: 0.01, value: 0.35, onChange: vi.fn() }),
        createElement(CollapsibleSection, {
          isContentVisible: true,
          isOpen: true,
          onToggle: vi.fn(),
          title: 'Basic',
          children: createElement('p', null, 'body'),
        }),
        createElement(Button, null, 'Reset'),
      ),
    );
  });
}

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  useSettingsStore.setState(initial);
  useUIStore.setState(initialUI);
  document.documentElement.removeAttribute('data-classic');
  document.documentElement.removeAttribute('style');
});

describe('default look', () => {
  it.each([undefined, 'rapidroom' as const])('adds nothing Classic with the %s preset', (preset) => {
    mount(preset);
    expect(container.innerHTML).not.toContain('classic');
    expect(document.documentElement.hasAttribute('data-classic')).toBe(false);
    expect(document.documentElement.style.getPropertyValue('--classic-section-body')).toBe('');
  });

  it('keeps the default slider, section and button classes', () => {
    mount('rapidroom');
    expect(container.querySelector('input[type="range"]')!.className).toBe(
      'absolute top-1/2 left-0 w-full h-7 -translate-y-1/2 appearance-none bg-transparent cursor-pointer m-0 p-0 slider-input z-10  ',
    );
    expect(resetButton().className).toMatch(/bg-accent/);
    expect(resetButton().className).not.toMatch(/classic/);
    expect(container.firstElementChild!.children[1].className).toBe('bg-surface rounded-lg overflow-hidden shrink-0');
  });

  it('changes no theme: the Dark theme keeps its values and no theme carries Classic tokens', () => {
    const dark = THEMES.find((theme) => theme.id === Theme.Dark)!;
    expect(dark.cssVariables).toEqual({
      '--app-bg-primary': 'rgb(24, 24, 24)',
      '--app-bg-secondary': 'rgb(35, 35, 35)',
      '--app-surface': 'rgb(28, 28, 28)',
      '--app-card-active': 'rgb(43, 43, 43)',
      '--app-button-text': 'rgb(0, 0, 0)',
      '--app-text-primary': 'rgb(232, 234, 237)',
      '--app-text-secondary': 'rgb(158, 158, 158)',
      '--app-accent': 'rgb(255, 255, 255)',
      '--app-border-color': 'rgb(45, 45, 45)',
      '--app-hover-color': 'rgb(255, 255, 255)',
      '--app-menu-hover': 'rgb(24, 24, 24)',
      '--app-color-scheme': 'dark',
    });
    for (const theme of THEMES) {
      expect(Object.keys(theme.cssVariables).filter((key) => key.includes('classic'))).toEqual([]);
    }
  });
});

describe.each([
  ['classic', 'classic'],
  ['classic-dark', 'classic'],
  ['lightroom', 'classic'],
] as const)('%s preset', (preset, variant) => {
  it('turns on the Classic look and tokens', () => {
    mount(preset);
    const root = document.documentElement;
    expect(root.getAttribute('data-classic')).toBe(variant);
    expect(root.style.getPropertyValue('--classic-section-body')).toBe('#1c1c1c');
    expect(root.style.getPropertyValue('--classic-radius-section')).toBe('15px');
    expect(root.style.getPropertyValue('--classic-shadow')).toBe('0 1px 2px 0 rgb(0 0 0 / 0.05)');
    expect(container.querySelector('input[type="range"]')!.className).toContain('classic-slider-input');
    expect(container.querySelector('.classic-section-header')).not.toBeNull();
    expect(container.querySelector('.classic-section-triangle')!.textContent).toBe('▾');
    expect(resetButton().className).toContain('classic-button');
    expect(container.textContent).toContain('+ 0.35');
  });

  it('restores the user’s theme in video and brings Classic back when returning to photos', () => {
    const dark = THEMES.find((theme) => theme.id === Theme.Dark)!;
    const html = document.documentElement;
    const { style } = document.body;
    html.style.setProperty('--app-bg-secondary', dark.cssVariables['--app-bg-secondary']);
    mount(preset);
    const pinnedPanel = style.getPropertyValue('--app-bg-secondary');
    expect(pinnedPanel).toBeTruthy();

    act(() => useUIStore.getState().enterWorkspace('video'));
    expect(html.hasAttribute('data-classic')).toBe(false);
    expect(html.style.getPropertyValue('--classic-section-body')).toBe('');
    expect(style.getPropertyValue('--app-bg-secondary')).toBe('');
    expect(style.getPropertyValue('--color-bg-secondary')).toBe('');
    expect(html.style.getPropertyValue('--app-bg-secondary')).toBe('rgb(35, 35, 35)');
    expect(container.innerHTML).not.toContain('classic');
    expect(container.textContent).not.toContain('+ 0.35');
    expect(useSettingsStore.getState().appSettings?.workspacePreset).toBe(preset);

    act(() => useUIStore.getState().enterWorkspace('photo'));
    expect(html.getAttribute('data-classic')).toBe(variant);
    expect(style.getPropertyValue('--app-bg-secondary')).toBe(pinnedPanel);
    expect(resetButton().className).toContain('classic-button');
  });

  it('removes the tokens again when the default preset comes back', () => {
    mount(preset);
    mount('rapidroom');
    expect(document.documentElement.hasAttribute('data-classic')).toBe(false);
    expect(document.documentElement.style.getPropertyValue('--classic-section-body')).toBe('');
    expect(container.innerHTML).not.toContain('classic');
  });
});
