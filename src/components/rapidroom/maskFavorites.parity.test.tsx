// @vitest-environment jsdom
import { act, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import AdjustmentSection from '../adjustments/AdjustmentSection';
import MaskFavorites, { maskFavoritesMenu } from './MaskFavorites';
import MaskFavoritesSubMenu from './MaskFavoritesSubMenu';
import { MASK_SLIDERS, READY_MASK_FAVORITES, maskFavoritesOf } from '../../utils/rapidroom/maskFavorites';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_ADJUSTMENTS, type MaskAdjustments } from '../../utils/adjustments';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { AppSettings } from '../../types/settings';
import type { SelectedImage } from '../../types/editor';
import { invoke } from '../../test/tauriMock';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  Trans: ({ children }: { children: ReactNode }) => children,
}));
vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const t = ((key: string) => key) as never;
const editor = useEditorStore.getState();
const settings = useSettingsStore.getState();
const asShot = { temperature: 5200, tint: 8 };
let root: Root;
let node: HTMLDivElement;
let mask: MaskAdjustments;

const setMask = (update: (current: MaskAdjustments) => MaskAdjustments) => {
  mask = update(mask);
};
const save = (appSettings: Partial<AppSettings>) =>
  useSettingsStore.setState({ appSettings: appSettings as AppSettings });
const render = (children: ReactNode) => act(async () => root.render(children));
const favorites = () => (
  <MaskFavorites
    activeTools={mask.activeTools ?? {}}
    adjustments={mask}
    setAdjustments={setMask}
    onContextMenu={() => {}}
  />
);
const section = (name: string) => (
  <AdjustmentSection
    sectionName={name}
    activeTools={mask.activeTools ?? {}}
    onToggleTool={() => {}}
    adjustments={mask}
    setAdjustments={setMask}
    isForMask
    appSettings={useSettingsStore.getState().appSettings}
  />
);
const row = (key: string) => node.querySelector<HTMLElement>(`[data-slider-row][data-slider-key="${key}"]`);
const range = (key: string) => row(key)!.querySelector<HTMLInputElement>('input[type="range"]')!;

/** All of a slider but its label: its range, look, previews and its name for hold-to-drag. */
const traits = (key: string) => {
  const element = row(key)!;
  const input = range(key);
  return {
    ...Object.fromEntries(
      [...input.attributes].filter(({ name }) => !name.startsWith('aria')).map(({ name, value }) => [name, value]),
    ),
    clipping: undefined,
    hasClipping: Object.keys(input.dataset).join(),
    speedEdit: element.dataset.speedEditId,
    text: element.querySelector('[data-slider-value]')!.textContent,
    tracks: [...input.parentElement!.children].map((child) => `${child.className} ${child.getAttribute('style')}`),
  };
};
const press = (key: string) =>
  act(async () => void range(key).dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })));

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  mask = structuredClone(INITIAL_MASK_ADJUSTMENTS);
  useEditorStore.setState({
    selectedImage: { path: '/a.arw', isRaw: true, asShotWhiteBalance: asShot, exif: {} } as unknown as SelectedImage,
    adjustments: structuredClone(INITIAL_ADJUSTMENTS),
    activeMaskContainerId: 'mask',
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  useEditorStore.setState(editor, true);
  useSettingsStore.setState(settings, true);
});

describe('a favorite is the slider of its section', () => {
  const light = { temperature: 4200, tint: 12 };
  const cases = [
    ...MASK_SLIDERS.map((slider) => ({ name: slider.key, slider, kelvin: false })),
    ...MASK_SLIDERS.filter(({ tool }) => tool === 'whiteBalance').map((slider) => ({
      name: `${slider.key} in Kelvin`,
      slider,
      kelvin: true,
    })),
  ];
  it.each(cases)('$name', async ({ slider, kelvin }) => {
    const { key } = slider;
    const start: MaskAdjustments = kelvin
      ? { ...mask, whiteBalance: light, whiteBalanceMode: 'absolute' }
      : { ...mask, [key]: 3 };
    save({ maskFavorites: [key], adjustmentLayout: { hiddenTools: [] } });

    mask = start;
    await render(section(slider.section));
    const inSection = traits(key);
    await press(key);
    const afterSection = mask;

    mask = start;
    await render(favorites());
    expect(traits(key)).toEqual(inSection);
    await press(key);
    expect(mask).toEqual(afterSection);
    expect(mask).not.toEqual(start);
  });
});

it('offers every simple slider the sections of a mask have', async () => {
  save({ adjustmentLayout: { hiddenTools: [] } });
  const known = new Set(MASK_SLIDERS.map((slider) => slider.key));
  // They need a choice first: which color, which curve, which kind of blur.
  const needsChoice = /^(hsl|colorGrading|parametricCurve|motionBlur)/;
  for (const name of ['basic', 'curves', 'color', 'details', 'effects']) {
    await render(section(name));
    const keys = [...node.querySelectorAll<HTMLElement>('[data-slider-row]')].map((item) => item.dataset.sliderKey);
    // The brightness of the three color grading wheels is the only slider without a key.
    expect(keys.filter((key) => key === undefined)).toHaveLength(name === 'color' ? 3 : 0);
    expect(keys.filter((key) => key && !known.has(key) && !needsChoice.test(key))).toEqual([]);
  }
});

it('shows nothing without favorites, and the chosen ones in their order', async () => {
  save({});
  await render(favorites());
  expect(node.innerHTML).toBe('');
  await act(async () => save({ maskFavorites: ['clarity', 'exposure', 'fromTheFuture', 'clarity'] }));
  expect([...node.querySelectorAll<HTMLElement>('[data-slider-row]')].map((item) => item.dataset.sliderKey)).toEqual([
    'clarity',
    'exposure',
  ]);
});

it('dims a favorite whose tool is off, keeps one of a hidden section, and has no colors on black and white', async () => {
  save({ maskFavorites: ['exposure', 'clarity', 'saturation'], adjustmentLayout: { hiddenSections: ['basic'] } });
  mask = { ...mask, activeTools: { presence: false } };
  await render(favorites());
  expect(row('clarity')!.closest('.pointer-events-none')).not.toBeNull();
  expect(row('exposure')!.closest('.pointer-events-none')).toBeNull();
  expect(row('saturation')).not.toBeNull();
  await act(async () =>
    useEditorStore.setState((state) => ({ adjustments: { ...state.adjustments, monochromeEnabled: true } })),
  );
  expect(row('saturation')).toBeNull();
});

it('adds and removes the slider under the pointer', async () => {
  save({ maskFavorites: ['clarity'] });
  await render(section('basic'));
  const menu = () => maskFavoritesMenu(t, range('contrast')).slider;
  expect(menu()[0].label).toBe('editor.masks.favorites.add');
  await act(async () => menu()[0].onClick!());
  const keys = () => maskFavoritesOf(useSettingsStore.getState().appSettings).map((slider) => slider.key);
  expect(keys()).toEqual(['clarity', 'contrast']);
  expect(menu()[0].label).toBe('editor.masks.favorites.remove');
  await act(async () => menu()[0].onClick!());
  expect(keys()).toEqual(['clarity']);
  expect(maskFavoritesMenu(t, node).slider).toEqual([]);
  expect(invoke).toHaveBeenCalledWith('save_settings', { settings: { maskFavorites: ['clarity'] } });
});

it('adds the ready list with one click and keeps the others', async () => {
  save({ maskFavorites: ['clarity', 'whites'] });
  await render(<MaskFavoritesSubMenu />);
  const ready = () =>
    [...node.querySelectorAll('button')].find((button) => button.textContent === 'editor.masks.favorites.readyList');
  await act(async () => ready()!.click());
  expect(useSettingsStore.getState().appSettings!.maskFavorites).toEqual([...READY_MASK_FAVORITES, 'clarity']);
  expect(ready()).toBeUndefined();
});
