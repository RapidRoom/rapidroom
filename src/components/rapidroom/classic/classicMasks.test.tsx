// @vitest-environment jsdom
import { act, createElement, type ReactElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { Circle } from 'lucide-react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import MasksPanel from '../../panel/right/MasksPanel';
import ToolTile from '../../ui/ToolTile';
import Switch from '../../ui/Switch';
import { ContextMenuProvider, useContextMenu } from '../../../context/ContextMenuContext';
import { useApplyClassicLook } from '../../../hooks/rapidroom/useClassicLook';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useEditorStore } from '../../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_ADJUSTMENTS, INITIAL_MASK_CONTAINER } from '../../../utils/adjustments';
import { invoke } from '../../../test/tauriMock';
import { Mask, SubMaskMode } from '../../../types/masks';
import type { AppSettings } from '../../../types/settings';
import type { SelectedImage } from '../../../types/editor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('tauri-plugin-clerk', () => ({ initClerk: vi.fn() }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  Trans: ({ children }: { children: unknown }) => children,
}));

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
});

const initialSettings = useSettingsStore.getState();
const initialEditor = useEditorStore.getState();
let root: Root;
let container: HTMLDivElement;

function Look({ children }: { children: ReactElement }) {
  useApplyClassicLook();
  return children;
}

const subMask = (id: string, type: Mask, mode: SubMaskMode) => ({
  id,
  type,
  mode,
  invert: false,
  opacity: 100,
  visible: true,
  parameters: {},
});

function seedMasks(selectedSub: string | null = 's2') {
  const masks = [
    {
      ...INITIAL_MASK_CONTAINER,
      id: 'm1',
      name: 'Mask 1',
      visible: true,
      subMasks: [
        subMask('s1', Mask.Linear, SubMaskMode.Additive),
        subMask('s2', Mask.Radial, SubMaskMode.Subtractive),
        subMask('s3', Mask.Brush, SubMaskMode.Intersect),
      ],
      adjustments: INITIAL_MASK_ADJUSTMENTS,
    },
  ];
  useEditorStore.setState({
    adjustments: { ...INITIAL_ADJUSTMENTS, masks },
    selectedImage: { path: '/test.raw', width: 6000, height: 4000, isReady: true, exif: {} } as SelectedImage,
    activeMaskContainerId: 'm1',
    activeMaskId: selectedSub,
  });
}

async function mount(preset: AppSettings['workspacePreset'], element: ReactElement) {
  useSettingsStore.setState({
    appSettings: { ...initialSettings.appSettings, workspacePreset: preset } as AppSettings,
  });
  await act(async () => root.render(createElement(Look, null, createElement(ContextMenuProvider, null, element))));
}

beforeEach(() => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  useSettingsStore.setState(initialSettings, true);
  useEditorStore.setState(initialEditor, true);
  document.documentElement.removeAttribute('data-classic');
  document.documentElement.removeAttribute('style');
  document.body.removeAttribute('style');
});

const classicMarks = (html: string) => html.match(/classic[-\w]*/g) ?? [];

describe('Masks panel: default look', () => {
  it.each([undefined, 'rapidroom' as const])('adds nothing Classic with the %s preset', async (preset) => {
    seedMasks();
    await mount(preset, createElement(MasksPanel));
    expect(container.textContent).toContain('Mask 1');
    expect(container.querySelectorAll('[role="button"], div').length).toBeGreaterThan(10);
    expect(classicMarks(container.innerHTML)).toEqual([]);
    expect(container.innerHTML).not.toContain('data-classic');
  });

  it('keeps the default class strings of a row, a tool tile and a switch', async () => {
    seedMasks();
    await mount(
      'rapidroom',
      createElement(
        'div',
        null,
        createElement(MasksPanel),
        createElement(ToolTile, { icon: Circle, label: 'Radial' }),
        createElement(Switch, { checked: true, onChange: vi.fn(), label: 'Invert' }),
      ),
    );
    const html = container.innerHTML;
    expect(html).toContain('flex items-center gap-2 p-2 rounded-md transition-colors group');
    expect(html).toContain(
      'bg-surface text-text-primary rounded-lg p-2 flex flex-col items-center justify-center gap-2 aspect-square transition-colors hover:bg-card-active active:bg-accent/20',
    );
    expect(html).toContain('w-full h-full bg-card-active/50 rounded-full shadow-inner');
    expect(html).toContain('absolute top-0.5 left-0.5 w-4 h-4 rounded-full transition-colors bg-accent');
    expect(classicMarks(html)).toEqual([]);
  });
});

describe.each(['classic', 'classic-dark'] as const)('Masks panel: %s', (preset) => {
  const rows = () => [...container.querySelectorAll<HTMLElement>('.classic-mask-row')];

  it('marks the selected component and no other row', async () => {
    seedMasks('s2');
    await mount(preset, createElement(MasksPanel));
    expect(rows()).toHaveLength(4);
    const selected = rows().filter((row) => row.dataset.classicState === 'selected');
    expect(selected).toHaveLength(1);
    expect(selected[0].querySelector<HTMLElement>('.classic-mask-thumb')?.dataset.classicMode).toBe('subtractive');
  });

  it('marks the container row, not a component, when only the mask is selected', async () => {
    seedMasks(null);
    await mount(preset, createElement(MasksPanel));
    const selected = rows().filter((row) => row.dataset.classicState === 'selected');
    expect(selected).toHaveLength(1);
    expect(selected[0].textContent).toContain('Mask 1');
  });

  it('draws add, subtract and intersect components as white, black and grey tiles', async () => {
    seedMasks();
    await mount(preset, createElement(MasksPanel));
    const modes = [...container.querySelectorAll<HTMLElement>('.classic-mask-thumb')].map(
      (tile) => tile.dataset.classicMode,
    );
    expect(modes).toEqual(['additive', 'subtractive', 'intersect']);
  });

  it('styles the headings, names, Add rows and the component list', async () => {
    seedMasks();
    await mount(preset, createElement(MasksPanel));
    expect(container.querySelectorAll('.classic-mask-heading').length).toBeGreaterThanOrEqual(2);
    expect(container.querySelectorAll('.classic-mask-name').length).toBe(4);
    expect(container.querySelectorAll('.classic-mask-add').length).toBe(2);
    expect(container.querySelectorAll('.classic-mask-children').length).toBe(1);
  });

  it('marks a hidden component and all components of a hidden mask', async () => {
    seedMasks();
    await mount(preset, createElement(MasksPanel));
    const [mask, component] = rows();
    await act(async () =>
      component.querySelector<HTMLButtonElement>('[data-tooltip="editor.masks.actions.hideComponent"]')!.click(),
    );
    expect(rows().filter((row) => row.classList.contains('classic-mask-hidden'))).toEqual([component]);
    await act(async () =>
      mask.querySelector<HTMLButtonElement>('[data-tooltip="editor.masks.actions.hideMask"]')!.click(),
    );
    expect(rows().filter((row) => row.classList.contains('classic-mask-hidden'))).toEqual(rows());
    expect(rows().some((row) => row.classList.contains('opacity-50'))).toBe(false);
  });

  it('styles the tool tiles of the empty state', async () => {
    seedMasks();
    useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, masks: [] } });
    await mount(
      preset,
      createElement(
        'div',
        null,
        createElement(MasksPanel),
        createElement(ToolTile, { icon: Circle, label: 'Unrelated tool' }),
      ),
    );
    expect(container.querySelectorAll('.classic-mask-tool-tile').length).toBeGreaterThan(6);
    const unrelatedTool = Array.from(container.querySelectorAll('span')).find(
      (label) => label.textContent === 'Unrelated tool',
    );
    expect(unrelatedTool?.parentElement?.classList.contains('classic-mask-tool-tile')).toBe(false);
  });

  it('styles switches, and carries the on/off state for the CSS', async () => {
    await mount(
      preset,
      createElement(
        'div',
        null,
        createElement(Switch, { checked: true, onChange: vi.fn(), label: 'Invert' }),
        createElement(Switch, { checked: false, onChange: vi.fn() }),
      ),
    );
    const tracks = [...container.querySelectorAll<HTMLElement>('.classic-switch-track')];
    expect(tracks.map((track) => track.dataset.classicChecked)).toEqual(['true', 'false']);
    expect(container.querySelectorAll('.classic-switch-knob')).toHaveLength(2);
    expect(container.querySelectorAll('.classic-switch-label')).toHaveLength(1);
  });

  it('gives the add-mask menu and its items the Classic look', async () => {
    function OpenMenu() {
      const { showContextMenu } = useContextMenu();
      return createElement(
        'button',
        {
          onClick: () =>
            showContextMenu(10, 10, [
              { label: 'Linear', onClick: vi.fn() },
              { label: 'Delete', isDestructive: true, onClick: vi.fn() },
            ]),
        },
        'open',
      );
    }
    await mount(preset, createElement(OpenMenu));
    await act(async () => container.querySelector('button')!.click());
    const menu = document.querySelector('[role="menu"]')!;
    expect(menu.classList.contains('classic-menu')).toBe(true);
    expect(menu.querySelectorAll('.classic-menu-item')).toHaveLength(2);
  });
});

describe('menu: default look', () => {
  it('adds nothing Classic to a context menu', async () => {
    function OpenMenu() {
      const { showContextMenu } = useContextMenu();
      return createElement(
        'button',
        { onClick: () => showContextMenu(10, 10, [{ label: 'Linear', onClick: vi.fn() }]) },
        'open',
      );
    }
    await mount('rapidroom', createElement(OpenMenu));
    await act(async () => container.querySelector('button')!.click());
    const menu = document.querySelector('[role="menu"]')!;
    expect(menu.className).toBe('backdrop-blur-md rounded-lg shadow-xl bg-surface/95 p-2 w-max min-w-64 max-w-80');
    expect(classicMarks(menu.outerHTML)).toEqual([]);
  });
});
