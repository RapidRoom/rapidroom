// @vitest-environment jsdom
// Favorites in the real Masks panel: the same slider stands there twice.
import { act, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import MasksPanel from '../panel/right/MasksPanel';
import SpeedEditOverlay from '../panel/editor/overlays/SpeedEditOverlay';
import { debouncedSave, debouncedSetHistory } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_ADJUSTMENTS, INITIAL_MASK_CONTAINER } from '../../utils/adjustments';
import { READY_MASK_FAVORITES } from '../../utils/rapidroom/maskFavorites';
import { invoke } from '../../test/tauriMock';
import { Panel, type Option } from '../../types/ui';
import type { AppSettings } from '../../types/settings';
import type { SelectedImage } from '../../types/editor';

const menu = vi.hoisted(() => vi.fn());
vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('tauri-plugin-clerk', () => ({ initClerk: vi.fn() }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  Trans: ({ children }: { children: ReactNode }) => children,
}));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const editor = useEditorStore.getState();
const settings = useSettingsStore.getState();
const ui = useUIStore.getState();
const offsetParent = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetParent')!;
let root: Root;
let node: HTMLDivElement;

const mount = async (maskFavorites: string[] | undefined) => {
  useSettingsStore.setState({
    appSettings: { maskFavorites, adjustmentLayout: { hiddenTools: [] } } as unknown as AppSettings,
  });
  await act(async () =>
    root.render(
      <>
        <MasksPanel />
        <SpeedEditOverlay />
      </>,
    ),
  );
};
const rows = (key: string) => [...node.querySelectorAll<HTMLElement>(`[data-slider-row][data-slider-key="${key}"]`)];
const isFavorite = (row: HTMLElement) => !!row.closest('[data-mask-favorites]');
const favorite = (key: string) => rows(key).find(isFavorite)!;
const shown = (key: string) => rows(key).map((row) => row.querySelector('[data-slider-value]')!.textContent);
const masks = () => useEditorStore.getState().adjustments.masks;
const press = (row: HTMLElement, key: string) =>
  act(async () =>
    row
      .querySelector('input[type="range"]')!
      .dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })),
  );
const type = async (row: HTMLElement, text: string) => {
  await act(async () => row.querySelector<HTMLElement>('[data-slider-value]')!.click());
  const input = row.querySelector<HTMLInputElement>('input[type="text"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => void input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
};
const isFolded = (section: string) => {
  const title = [...node.querySelectorAll<HTMLElement>('[data-slider-panel] *')].find(
    (element) => !element.children.length && element.textContent === `editor.adjustments.sections.${section}`,
  )!;
  return title.closest<HTMLElement>('.overflow-hidden')!.querySelector<HTMLElement>('.transition-all')!.style.height;
};

beforeEach(() => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  // jsdom has no layout: everything on the page counts as visible.
  Object.defineProperty(HTMLElement.prototype, 'offsetParent', { configurable: true, get: () => document.body });
  HTMLElement.prototype.scrollIntoView = vi.fn();
  const edit = {
    ...INITIAL_ADJUSTMENTS,
    masks: ['m1', 'm2'].map((id) => ({
      ...INITIAL_MASK_CONTAINER,
      id,
      name: id,
      visible: true,
      subMasks: [],
      adjustments: structuredClone(INITIAL_MASK_ADJUSTMENTS),
    })),
  };
  useEditorStore.getState().resetHistory(edit);
  useEditorStore.setState({
    adjustments: edit,
    selectedImage: { path: '/test.raw', width: 6000, height: 4000, isReady: true, exif: {} } as SelectedImage,
    activeMaskContainerId: 'm1',
    activeMaskId: null,
  });
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.Masks, isSettingsOpen: false });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  Object.defineProperty(HTMLElement.prototype, 'offsetParent', offsetParent);
  useEditorStore.setState(editor, true);
  useSettingsStore.setState(settings, true);
  useUIStore.setState(ui, true);
});

it('is one value: a change in one place shows in the other, in this mask only, as one step to undo', async () => {
  await mount(['contrast', 'clarity']);
  expect(rows('contrast').map(isFavorite)).toEqual([true, false]);
  const steps = useEditorStore.getState().history.length;
  for (const key of ['ArrowRight', 'ArrowRight', 'ArrowRight']) await press(favorite('contrast'), key);
  const value = masks()[0].adjustments.contrast;
  expect(value).toBeGreaterThan(0);
  expect(shown('contrast')).toEqual([String(value), String(value)]);
  expect(masks()[1].adjustments.contrast).toBe(0);
  await act(async () => debouncedSetHistory.flush());
  expect(useEditorStore.getState().history).toHaveLength(steps + 1);

  await act(async () => useEditorStore.setState({ activeMaskContainerId: 'm2' }));
  expect(shown('contrast')).toEqual(['0', '0']);
  await act(async () => useEditorStore.setState({ activeMaskContainerId: 'm1' }));
  await act(async () => useEditorStore.getState().undo());
  expect(shown('contrast')).toEqual(['0', '0']);
});

it('takes a typed number as its section does', async () => {
  await mount(['clarity', 'contrast', 'glowAmount']);
  for (const key of ['clarity', 'contrast', 'glowAmount'] as const) {
    const [inFavorites, inSection] = rows(key);
    await type(inFavorites, '12.7');
    const typed = masks()[0].adjustments[key];
    await type(inSection, '12.7');
    expect(typed).toBe(masks()[0].adjustments[key]);
  }
});

it('folds Basic only when its own sliders are on top', async () => {
  for (const [favorites, folded] of [
    [undefined, false],
    [['clarity', 'temperature'], false],
    [READY_MASK_FAVORITES, true],
  ] as const) {
    await mount(favorites as string[] | undefined);
    expect(isFolded('basic') === '0px').toBe(folded);
    await act(async () => root.render(null));
  }
});

it('is in the speed list once: the favorite, or the one in use', async () => {
  await mount(['contrast', 'temperature']);
  const key = (code: string, name: string, kind = 'keydown') =>
    act(async () => void window.dispatchEvent(new KeyboardEvent(kind, { code, key: name, bubbles: true })));
  const current = () => useEditorStore.getState().speedEditTarget?.current?.label;
  await key('KeyW', 'w');
  const seen = [current()];
  const first = useEditorStore.getState().speedEditTarget;
  for (let i = 0; i < 30; i += 1) {
    await key('KeyD', 'd');
    if (useEditorStore.getState().speedEditTarget === first) break;
    seen.push(current());
  }
  await key('KeyW', 'w', 'keyup');
  expect(seen.slice(0, 2)).toEqual(['adjustments.basic.contrast', 'adjustments.color.temperature']);
  expect(new Set(seen).size).toBe(seen.length);
  expect(seen).toContain('adjustments.basic.exposure');

  // The one in the section counts while it is the one in use: the next slider is the one below it.
  const inSection = rows('contrast').find((row) => !isFavorite(row))!;
  await act(async () => void inSection.dispatchEvent(new Event('pointerdown', { bubbles: true })));
  await key('KeyW', 'w');
  await key('KeyD', 'd');
  await key('KeyW', 'w', 'keyup');
  expect(current()).toBe('adjustments.basic.highlights');
});

it('offers favorites in the right-click menu of a section and of the favorites', async () => {
  await mount(['clarity']);
  const open = async (row: HTMLElement) => {
    await act(async () => void row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
    return (menu.mock.calls.at(-1)![2] as Option[]).map(({ label }) => label);
  };
  expect(await open(rows('contrast')[0])).toEqual(
    expect.arrayContaining(['editor.masks.favorites.add', 'editor.masks.favorites.customize']),
  );
  expect(await open(favorite('clarity'))).toEqual([
    'editor.masks.favorites.remove',
    undefined,
    'editor.masks.favorites.customize',
  ]);
});
