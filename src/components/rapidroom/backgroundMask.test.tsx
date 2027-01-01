// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import MasksPanel from '../panel/right/MasksPanel';
import { ContextMenuProvider } from '../../context/ContextMenuContext';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useEditorStore } from '../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { featherChange } from '../../utils/rapidroom/edgeFeather';
import { invoke } from '../../test/tauriMock';
import { Mask, SubMaskMode, type SubMask } from '../../types/masks';
import type { SelectedImage } from '../../types/editor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('tauri-plugin-clerk', () => ({ initClerk: vi.fn() }));
vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  Trans: ({ children }: { children: unknown }) => children,
}));

const initialSettings = useSettingsStore.getState();
const initialEditor = useEditorStore.getState();
let root: Root;
let container: HTMLDivElement;

beforeAll(async () => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
  await i18n.init({
    lng: 'en',
    resources: {
      en: { translation: { masks: { types: { background: 'Background', foreground: 'Foreground' } } } },
    },
  });
});

beforeEach(async () => {
  invoke.mockImplementation(async (command) => {
    if (command === 'load_settings') return {};
    if (command === 'generate_ai_foreground_mask') return { maskDataBase64: 'data:image/png;base64,AAAA' };
    return [];
  });
  localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  useEditorStore.setState({
    adjustments: { ...INITIAL_ADJUSTMENTS, masks: [] },
    selectedImage: { path: '/test.raw', width: 6000, height: 4000, isReady: true, exif: {} } as SelectedImage,
    activeMaskContainerId: null,
    activeMaskId: null,
  });
  await act(async () => root.render(createElement(ContextMenuProvider, null, createElement(MasksPanel))));
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  useSettingsStore.setState(initialSettings, true);
  useEditorStore.setState(initialEditor, true);
});

const clickTile = async (label: string) => {
  const tile = [...container.querySelectorAll('span')].find((el) => el.textContent === label)!;
  await act(async () => tile.click());
  return useEditorStore.getState().adjustments.masks;
};

describe('Background mask', () => {
  it('is an inverted Foreground mask after one click', async () => {
    const [mask] = await clickTile('Background');
    expect(mask.invert).toBe(false);
    expect(mask.subMasks).toHaveLength(1);
    expect(mask.subMasks[0]).toMatchObject({ type: Mask.AiForeground, invert: true, name: 'Background' });
    expect(mask.subMasks[0].parameters.maskDataBase64).toContain('AAAA');
    expect(invoke.mock.calls.filter(([command]) => command === 'generate_ai_foreground_mask')).toHaveLength(1);
  });

  it('makes no mask on a photo without a subject', async () => {
    invoke.mockImplementation(async (command) =>
      command === 'generate_ai_foreground_mask'
        ? { maskDataBase64: 'data:image/png;base64,AAAA', noResult: 'No foreground found' }
        : [],
    );
    expect(await clickTile('Background')).toEqual([]);
    expect(useEditorStore.getState()).toMatchObject({ activeMaskContainerId: null, activeMaskId: null });
    expect(toast.error).toHaveBeenCalledWith('Background Mask Failed: No foreground found');
  });

  it('leaves Foreground as it was', async () => {
    const [mask] = await clickTile('Foreground');
    expect(mask.subMasks[0]).toMatchObject({ type: Mask.AiForeground, invert: false, name: 'Foreground' });
  });
});

describe('Feather', () => {
  const mask = (type: Mask, parameters: object): SubMask => ({
    id: 's',
    type,
    mode: SubMaskMode.Additive,
    invert: false,
    opacity: 100,
    visible: true,
    parameters,
  });

  it('keeps the outline from 0 on, and the old look of a mask that was feathered before', () => {
    expect(featherChange(mask(Mask.AiSky, { feather: 0 }), 30)).toEqual({ feather: 30, edgeFeather: true });
    expect(featherChange(mask(Mask.AiSubject, {}), 30)).toEqual({ feather: 30, edgeFeather: true });
    expect(featherChange(mask(Mask.AiForeground, { feather: 20 }), 30)).toEqual({ feather: 30 });
    expect(featherChange(mask(Mask.AiDepth, { feather: 0 }), 30)).toEqual({ feather: 30 });
  });
});
