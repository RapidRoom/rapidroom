// @vitest-environment jsdom
// The Masks panel's workflow after Greycard's Masks tab: the pinned list, row hover, the overlay
// hiding itself for an edit, and the join glyphs on shape rows.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import MasksPanel from '../panel/right/MasksPanel';
import { ContextMenuProvider } from '../../context/ContextMenuContext';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useEditorStore } from '../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_ADJUSTMENTS, INITIAL_MASK_CONTAINER } from '../../utils/adjustments';
import { MASK_LIMIT } from '../../utils/rapidroom/maskLimit';
import { invoke } from '../../test/tauriMock';
import { Mask, SubMaskMode } from '../../types/masks';
import type { SelectedImage } from '../../types/editor';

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

const subMask = (id: string, type: Mask, mode: SubMaskMode) => ({
  id,
  type,
  mode,
  invert: false,
  opacity: 100,
  visible: true,
  parameters: {},
});

function seedMasks(activeMaskId: string | null = 's2') {
  const masks = [
    {
      ...INITIAL_MASK_CONTAINER,
      id: 'm1',
      name: 'Mask 1',
      visible: true,
      subMasks: [
        { ...subMask('s1', Mask.Linear, SubMaskMode.Additive), name: 'Linear' },
        { ...subMask('s2', Mask.Radial, SubMaskMode.Subtractive), name: 'Radial' },
        { ...subMask('s3', Mask.Brush, SubMaskMode.Intersect), name: 'Brush' },
      ],
      adjustments: INITIAL_MASK_ADJUSTMENTS,
    },
    { ...INITIAL_MASK_CONTAINER, id: 'm2', name: 'Mask 2', visible: true, subMasks: [] },
  ];
  useEditorStore.setState({
    adjustments: { ...INITIAL_ADJUSTMENTS, masks },
    selectedImage: { path: '/test.raw', width: 6000, height: 4000, isReady: true, exif: {} } as SelectedImage,
    activeMaskContainerId: 'm1',
    activeMaskId,
  });
}

async function mount() {
  await act(async () => root.render(createElement(ContextMenuProvider, null, createElement(MasksPanel))));
}

beforeEach(() => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  useSettingsStore.setState(initialSettings, true);
  useEditorStore.setState(initialEditor, true);
});

const foldButton = () => container.querySelector<HTMLButtonElement>('button[aria-expanded]')!;
const rows = () => container.querySelector<HTMLElement>('[data-testid="pinned-mask-list-rows"]');

describe('pinned mask list', () => {
  it('keeps the list outside the scrolling sections, with its own capped scroll', async () => {
    seedMasks();
    await mount();
    const list = rows();
    expect(list).not.toBeNull();
    expect(list!.textContent).toContain('Mask 1');
    expect(list!.textContent).toContain('Mask 2');
    expect(list!.className).toContain('overflow-y-auto');
    expect(list!.style.maxHeight).not.toBe('');
    const frame = list!.parentElement!;
    // Positioned, the frame turns partly black in WebKit and the rows jump to the top after a drop.
    for (const el of [frame, list!]) expect(el.className).not.toMatch(/\b(sticky|relative|absolute|fixed)\b/);
    const sections = [...frame.parentElement!.children].find((el) =>
      el.textContent!.includes('editor.masks.maskAdjustmentsTitle'),
    )!;
    expect(sections).not.toBe(frame);
    expect(sections.className).toContain('overflow-y-auto');
  });

  it('lets the tool tiles and the sections scroll together once no mask is left', async () => {
    seedMasks();
    await mount();
    await act(async () =>
      useEditorStore.setState((s) => ({
        adjustments: { ...s.adjustments, masks: [] },
        activeMaskContainerId: null,
        activeMaskId: null,
      })),
    );
    const title = [...container.querySelectorAll('*')].find(
      (el) => !el.children.length && el.textContent === 'editor.masks.maskAdjustmentsTitle',
    )!;
    expect(title.parentElement!.className).not.toContain('overflow-y-auto');
    expect(title.parentElement!.parentElement!.className).toContain('overflow-y-auto');
  });

  it('folds to one line naming what is being edited, and remembers it', async () => {
    seedMasks();
    await mount();
    expect(foldButton().getAttribute('aria-expanded')).toBe('true');
    await act(async () => foldButton().click());
    expect(rows()).toBeNull();
    expect(foldButton().getAttribute('aria-expanded')).toBe('false');
    expect(foldButton().textContent).toContain('Mask 1 · Radial');

    await act(async () => root.unmount());
    root = createRoot(container);
    await mount();
    expect(rows()).toBeNull();
    await act(async () => foldButton().click());
    expect(rows()).not.toBeNull();
  });
});

const rowNamed = (name: string) =>
  [...container.querySelectorAll<HTMLElement>('.group')].find((row) => row.textContent?.includes(name))!;
const hover = (el: HTMLElement, type: 'mouseover' | 'mouseout') =>
  act(async () => {
    el.dispatchEvent(new MouseEvent(type, { bubbles: true, relatedTarget: document.body }));
  });

describe('row hover', () => {
  it('names the hovered mask or shape for the canvas, without changing the selection', async () => {
    seedMasks(null);
    await mount();
    await hover(rowNamed('Mask 2'), 'mouseover');
    expect(useEditorStore.getState().maskHover).toEqual({ containerId: 'm2', subMaskId: null });
    await hover(rowNamed('Mask 2'), 'mouseout');
    expect(useEditorStore.getState().maskHover).toBeNull();

    await hover(rowNamed('Radial'), 'mouseover');
    expect(useEditorStore.getState().maskHover).toEqual({ containerId: 'm1', subMaskId: 's2' });
    expect(useEditorStore.getState().activeMaskContainerId).toBe('m1');
    expect(useEditorStore.getState().activeMaskId).toBeNull();
    await act(async () => root.unmount());
    root = createRoot(container);
    expect(useEditorStore.getState().maskHover).toBeNull();
  });
});

const setMask = (id: string, patch: Record<string, unknown>) =>
  act(async () => {
    useEditorStore.setState((s) => ({
      adjustments: {
        ...s.adjustments,
        masks: s.adjustments.masks.map((m) => (m.id === id ? { ...m, ...patch } : m)),
      },
    }));
  });
const hidden = () => useEditorStore.getState().isMaskOverlayHidden;
const eyeButton = () =>
  container.querySelector<HTMLButtonElement>('[data-tooltip="settings.keybinds.actions.toggle_mask_overlay"]')!;
const clickEye = () => act(async () => eyeButton().click());

describe('overlay hides for an edit', () => {
  it("hides when the mask's own sliders change, and shows again when they are reset", async () => {
    seedMasks(null);
    await mount();
    expect(hidden()).toBe(false);
    await setMask('m1', { adjustments: { ...INITIAL_MASK_ADJUSTMENTS, exposure: 0.5 } });
    expect(hidden()).toBe(true);
    await setMask('m1', { adjustments: INITIAL_MASK_ADJUSTMENTS });
    expect(hidden()).toBe(false);
  });

  it('leaves it for shape controls, and the eye button brings it back', async () => {
    seedMasks(null);
    await mount();
    await setMask('m1', { adjustments: { ...INITIAL_MASK_ADJUSTMENTS, exposure: 0.5 } });
    expect(hidden()).toBe(true);
    await setMask('m1', { invert: true });
    expect(hidden()).toBe(true);
    await clickEye();
    expect(hidden()).toBe(false);
    expect(useEditorStore.getState().activeMaskContainerId).toBe('m1');
    await setMask('m1', { invert: false });
    expect(hidden()).toBe(false);
    // Turned on by hand, the next slider change hides it again.
    await setMask('m1', { adjustments: { ...INITIAL_MASK_ADJUSTMENTS, exposure: 0.7 } });
    expect(hidden()).toBe(true);
  });

  it('shows the overlay when a mask with no edit is chosen', async () => {
    seedMasks(null);
    await mount();
    await setMask('m1', { adjustments: { ...INITIAL_MASK_ADJUSTMENTS, exposure: 0.5 } });
    expect(hidden()).toBe(true);
    await act(async () => useEditorStore.setState({ activeMaskContainerId: 'm2' }));
    expect(hidden()).toBe(false);
  });
});

describe('shape rows', () => {
  const shapeRow = (name: string) => rowNamed(name);
  const shapes = () => useEditorStore.getState().adjustments.masks[0].subMasks;

  it('show how each shape joins the mask, the first always adding', async () => {
    seedMasks();
    await mount();
    const glyphs = ['Linear', 'Radial', 'Brush'].map((name) => {
      const row = shapeRow(name);
      return row.querySelector('span.w-4, button.w-4')!.textContent;
    });
    expect(glyphs).toEqual(['+', '−', '∩']);
    expect(shapeRow('Linear').querySelector('button.w-4')).toBeNull();
  });

  it('cycle the join from its glyph, and invert one shape from its row', async () => {
    seedMasks();
    await mount();
    await act(async () => shapeRow('Radial').querySelector<HTMLButtonElement>('button.w-4')!.click());
    expect(shapes()[1].mode).toBe(SubMaskMode.Intersect);
    expect(useEditorStore.getState().activeMaskId).toBe('s2');

    const invert = () => shapeRow('Brush').querySelector<HTMLButtonElement>('button[aria-pressed]')!;
    expect(invert().getAttribute('aria-pressed')).toBe('false');
    await act(async () => invert().click());
    expect(shapes()[2].invert).toBe(true);
    expect(invert().getAttribute('aria-pressed')).toBe('true');
    expect(invert().className).toContain('text-accent');
  });
});

it('adds no mask while the photo is still opening', async () => {
  seedMasks();
  const { adjustments, selectedImage } = useEditorStore.getState();
  useEditorStore.setState({
    adjustments: { ...adjustments, masks: [] },
    activeMaskContainerId: null,
    activeMaskId: null,
    selectedImage: { ...selectedImage!, isReady: false },
  });
  await mount();
  const masks = () => useEditorStore.getState().adjustments.masks;
  const sky = () => container.querySelector('.lucide-cloud')!.parentElement!;
  expect(sky().className).toContain('cursor-not-allowed');
  await act(async () => sky().click());
  expect(masks()).toEqual([]);
  await act(async () => useEditorStore.setState({ selectedImage }));
  await act(async () => sky().click());
  expect(masks()).toHaveLength(1);
});

// #1350: a mask over the limit has no effect in the picture or the export.
it('marks the masks over the limit and adds no more', async () => {
  seedMasks(null);
  const { adjustments } = useEditorStore.getState();
  const working = (count: number) =>
    Array.from({ length: count }, (_, index) => ({
      ...adjustments.masks[0],
      id: `m${index}`,
      name: `Mask ${index}`,
      subMasks: [subMask(`s${index}`, Mask.Linear, SubMaskMode.Additive)],
    }));
  const show = (count: number) =>
    act(async () => useEditorStore.setState({ adjustments: { ...adjustments, masks: working(count) } }));
  const marks = () => container.querySelectorAll('[data-tooltip="editor.masks.limit.over"]');
  const add = () => container.querySelector('[data-tooltip="editor.masks.limit.reached"][aria-disabled="true"]');
  await mount();
  await show(MASK_LIMIT - 1);
  expect(add()).toBeNull();
  await show(MASK_LIMIT);
  expect(add()).not.toBeNull();
  expect(marks()).toHaveLength(0);
  await show(MASK_LIMIT + 1);
  expect(marks()).toHaveLength(1);
  expect(marks()[0].closest('.group')!.textContent).toContain(`Mask ${MASK_LIMIT}`);
});

// With a mask in the middle of the list, the last one that works would lose its place.
it('Duplicate adds no mask over the limit', async () => {
  seedMasks(null);
  const { adjustments } = useEditorStore.getState();
  const full = Array.from({ length: MASK_LIMIT }, (_, index) => ({
    ...adjustments.masks[0],
    id: `m${index}`,
    name: `Mask ${index}`,
    subMasks: [subMask(`s${index}`, Mask.Linear, SubMaskMode.Additive)],
  }));
  const show = (masks: typeof full) =>
    act(async () =>
      useEditorStore.setState({
        adjustments: { ...adjustments, masks },
        activeMaskContainerId: null,
        activeMaskId: null,
      }),
    );
  const count = () => useEditorStore.getState().adjustments.masks.length;
  const duplicate = async () => {
    const row = [...container.querySelectorAll<HTMLElement>('.group')].find((el) =>
      el.textContent?.includes('Mask 3'),
    )!;
    await act(async () => row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 5, clientY: 5 })));
    // The menu before this one can still be fading.
    const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')]
      .filter((el) => el.textContent?.trim() === 'editor.masks.actions.duplicateMask')
      .at(-1)!;
    await act(async () => item.click());
  };
  await show(full);
  await mount();
  await duplicate();
  expect(count()).toBe(MASK_LIMIT);
  await show(full.slice(1));
  await duplicate();
  expect(count()).toBe(MASK_LIMIT);
});
