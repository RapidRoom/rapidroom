// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import '../../../i18n';
import type { Preset } from '../../../types/editor';
import { mockCommand } from '../../../test/tauriMock';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { PRESET_HOVER_INTENT_DELAY_MS, clearPresetHoverPreview } from '../../../utils/presetHoverPreview';
import { useRecentPresetsStore } from '../../../utils/rapidroom/recentPresets';
import { debouncedSetHistory } from '../../../hooks/useEditorActions';
import PresetsPanel from './PresetsPanel';

const { webcrypto } = await vi.importActual<{ webcrypto: Crypto }>('node:crypto');
const { TextEncoder } = await vi.importActual<{ TextEncoder: typeof globalThis.TextEncoder }>('node:util');
const { toast, open, fixtures } = vi.hoisted(() => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), success: vi.fn(), dismiss: vi.fn() }),
  open: vi.fn(),
  fixtures: { presets: [] as { preset: Preset }[], isLoading: false, importPresetsFromFiles: vi.fn() },
}));
vi.mock('react-toastify', () => ({ toast }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open, save: vi.fn() }));
vi.mock('../../../hooks/usePresets', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../../hooks/usePresets')>()),
  usePresets: () => fixtures,
}));
vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let photos = 0;
let root: Root;
let container: HTMLDivElement;
beforeEach(async () => {
  Object.defineProperty(globalThis, 'crypto', { value: webcrypto, configurable: true });
  Object.defineProperty(globalThis, 'TextEncoder', { value: TextEncoder, configurable: true });
  mockCommand('load_applied_preset', () => null);
  mockCommand('save_applied_preset', () => undefined);
  fixtures.presets = [
    {
      preset: {
        id: 'partly',
        name: 'Partly',
        adjustments: { contrast: 20 },
        leftOut: [{ key: 'cameraProfile', name: 'Camera Vivid' }, { key: 'sharpening' }],
      },
    },
    { preset: { id: 'whole', name: 'Whole', adjustments: { contrast: 20 } } },
    {
      preset: {
        id: 'nothing',
        name: 'Nothing',
        adjustments: {},
        unavailableReason: 'nothingUsable',
        leftOut: [{ key: 'masks' }],
      },
    },
    {
      preset: { id: 'other', name: 'Other', adjustments: { contrast: 20 }, cameraModelRestriction: 'Sony ILCE-7RM5' },
    },
    { preset: { id: 'same', name: 'Same', adjustments: { contrast: 20 }, cameraModelRestriction: 'Sony ILCE-7C' } },
  ];
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: {
      path: `/${++photos}.raw`,
      isReady: true,
      exif: { Make: 'SONY', Model: 'ILCE-7C' },
    } as unknown as NonNullable<ReturnType<typeof useEditorStore.getState>['selectedImage']>,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  clearPresetHoverPreview();
  useRecentPresetsStore.getState().clearRecentPresets();
  debouncedSetHistory.cancel();
  vi.clearAllMocks();
});

const row = (name: string) => [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === name)!;
const titled = (name: string) => row(name).closest<HTMLElement>('[title]');
const click = (element: Element) =>
  act(async () => {
    element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
/** Applying a preset ends after the click. */
async function contrast(value: number) {
  const now = () => useEditorStore.getState().adjustments.contrast;
  for (let i = 0; i < 100 && now() !== value; i++) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
  }
  expect([now(), toast.info.mock.calls]).toEqual([value, []]);
}
async function hover(name: string) {
  await act(async () => row(name).dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 25));
  });
  return useEditorStore.getState().previewOverride;
}

it('marks a preset that was not taken over completely and says what is missing', () => {
  const text = titled('Partly')!.title;
  expect(text).toMatch(/camera profile \(Camera Vivid\), sharpening/i);
  expect(row('Partly').querySelector('[role=img]')?.getAttribute('aria-label')).toBe(text);
  expect(titled('Partly')!.style.opacity).toBe('1');
  expect(row('Whole').querySelector('[role=img]')).toBeNull();
  expect(titled('Whole')).toBeNull();
});

it('previews and applies it like any other preset', async () => {
  const preview = await hover('Partly');
  expect(preview?.contrast).toBe(20);
  await click(row('Partly'));
  await contrast(20);
  expect(useEditorStore.getState().adjustments).toMatchObject({ sharpness: preview!.sharpness });
});

it('keeps a preset without any effect and one for another camera blocked', async () => {
  for (const [name, reason] of [
    ['Nothing', /masks/i],
    ['Other', /ILCE-7RM5.*ILCE-7C|A7R.*A7C/i],
  ] as const) {
    expect(titled(name)!.title).toMatch(reason);
    expect(titled(name)!.style.opacity).toBe('0.4');
    expect(row(name).querySelector('[role=img]')).toBeNull();
    expect(await hover(name)).toBeNull();
    await click(row(name));
    expect(useEditorStore.getState().adjustments.contrast).toBe(0);
  }
  expect(titled('Same')).toBeNull();
  await click(row('Same'));
  await contrast(20);
  // One step: the blocked ones left none.
  expect(useEditorStore.getState().history).toHaveLength(2);
});

it('says once after an import what was left out', async () => {
  const button = container.querySelector('[data-tooltip="Import"], [aria-label*="mport"], [data-tooltip*="mport"]')!;
  open.mockResolvedValue(['/a.xmp']);
  fixtures.importPresetsFromFiles.mockResolvedValue({
    failures: [],
    warnings: [],
    summary: { imported: 24, partly: 9, blocked: 1, leftOut: [['cameraProfile', 7]] },
  });
  await click(button);
  expect(toast.info).toHaveBeenCalledTimes(1);
  expect(toast.info.mock.calls[0][0]).toMatch(/24.*9.*camera profile: 7.*1/i);

  const complete = { imported: 2, partly: 0, blocked: 0, leftOut: [] };
  fixtures.importPresetsFromFiles.mockResolvedValue({ failures: [], warnings: [], summary: complete });
  await click(button);
  expect(toast.info).toHaveBeenCalledTimes(1);
  expect(toast.success).toHaveBeenCalledTimes(1);
});
