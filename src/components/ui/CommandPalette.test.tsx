// @vitest-environment jsdom
import { act, createElement } from 'react';
import { toast } from 'react-toastify';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '../../i18n';
import { mockCommand } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { Panel } from '../../types/ui';
import CommandPalette from './CommandPalette';
import { usePresetCatalog } from '../../store/usePresetCatalog';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { createPointColor } from '../../utils/pointColor';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_ADJUSTMENTS } from '../../utils/adjustments';
import { loadAppliedPreset, useAppliedPresetStore } from '../../utils/appliedPreset';
import type { SelectedImage } from '../../types/editor';
import { registerAppActions } from '../../utils/appActions';
import { debouncedSetHistory } from '../../hooks/useEditorActions';
import { getOrientedDimensions, isCropWithinBounds } from '../../utils/cropUtils';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialEditor = useEditorStore.getState();
const initialUI = useUIStore.getState();
let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  usePresetCatalog.setState({ presets: [], loaded: false, isLoading: true });
  useAppliedPresetStore.setState({ records: {} });
  vi.useFakeTimers();
  mockCommand(Invokes.LoadPresets, () => []);
  const adjustments = structuredClone(INITIAL_ADJUSTMENTS);
  useEditorStore.getState().resetHistory(adjustments);
  useEditorStore.getState().setEditor({
    selectedImage: {
      path: '/owned/test.ARW',
      isReady: true,
      width: 6000,
      height: 4000,
      isRaw: true,
      thumbnailUrl: '',
      exif: null,
    } satisfies SelectedImage,
    previewOverride: null,
    showOriginal: false,
  });
  useUIStore.getState().setUI({ activeView: 'editor' });
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => root.render(createElement(CommandPalette)));
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  debouncedSetHistory.cancel();
  useEditorStore.setState(initialEditor, true);
  useUIStore.setState(initialUI, true);
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function open() {
  act(() =>
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', code: 'KeyK', ctrlKey: true, bubbles: true })),
  );
}
function input(): HTMLInputElement {
  return container.querySelector('input')!;
}
function type(value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), value);
    input().dispatchEvent(new Event('input', { bubbles: true }));
  });
}
function key(key: string) {
  act(() => input().dispatchEvent(new KeyboardEvent('keydown', { key, code: key, bubbles: true })));
}

describe('reviewer regression proofs', () => {
  it('typed shadows selects the Basic Shadows control', () => {
    open();
    type('shadows 20');
    key('Enter');
    expect(useEditorStore.getState().adjustments.shadows).toBe(20);
    expect(useEditorStore.getState().adjustments.colorGrading.shadows.hue).toBe(0);
  });
  it('changing a parametric slider regenerates the rendered curve', () => {
    act(() =>
      useEditorStore.getState().setEditor({
        adjustments: { ...useEditorStore.getState().adjustments, curveMode: 'parametric' },
      }),
    );
    const originalCurve = useEditorStore.getState().adjustments.curves.luma;
    open();
    type('parametricCurve.luma.shadows 20');
    key('Enter');
    expect(useEditorStore.getState().adjustments.parametricCurve?.luma.shadows).toBe(20);
    expect(useEditorStore.getState().adjustments.curves.luma).not.toEqual(originalCurve);
  });
  it('parametric preview switches modes and preserves point curves for Undo', () => {
    const original = useEditorStore.getState().adjustments;
    open();
    type('parametricCurve.luma.shadows 20');
    act(() => vi.advanceTimersByTime(151));
    const preview = useEditorStore.getState().previewOverride!;
    expect(preview.curveMode).toBe('parametric');
    expect(preview.pointCurves).toBe(original.curves);
    expect(preview.curves.luma).not.toEqual(original.curves.luma);
    expect(useEditorStore.getState().adjustments).toBe(original);
    key('Enter');
    expect(useEditorStore.getState().adjustments.curveMode).toBe('parametric');
    expect(useEditorStore.getState().history).toHaveLength(2);
    act(() => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments).toEqual(original);
  });
  it.each([0, 1, 2, 3].flatMap((orientation) => [-45, -15, 15, 45].map((rotation) => [orientation, rotation])))(
    'crop honors orientation %s and rotation %s',
    (orientationSteps, rotation) => {
      act(() =>
        useEditorStore
          .getState()
          .setEditor({ adjustments: { ...useEditorStore.getState().adjustments, orientationSteps, rotation } }),
      );
      open();
      type('crop 4:3');
      key('Enter');
      const { width, height } = getOrientedDimensions(6000, 4000, orientationSteps);
      expect(isCropWithinBounds(useEditorStore.getState().adjustments.crop!, width, height, rotation)).toBe(true);
    },
  );
  it('typed crop stays inside a rotated image', () => {
    act(() =>
      useEditorStore.getState().setEditor({
        adjustments: { ...useEditorStore.getState().adjustments, rotation: 30 },
      }),
    );
    open();
    type('crop 4:3');
    key('Enter');
    const crop = useEditorStore.getState().adjustments.crop!;
    expect(isCropWithinBounds(crop, 6000, 4000, 30)).toBe(true);
  });
});

describe('keyboard palette editing', () => {
  it('sets typed Exposure and records one undoable action', () => {
    open();
    type('exposure 0.7');
    key('Enter');
    expect(container.querySelector('[role=dialog]')).toBeNull();
    expect(useEditorStore.getState().adjustments.exposure).toBe(0.7);
    expect(useEditorStore.getState().history).toHaveLength(2);
    act(() => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments.exposure).toBe(0);
  });
  it('previews slider keyboard nudges without edits/history and reverts on Escape', () => {
    open();
    type('exposure');
    key('Enter');
    key('ArrowRight');
    key('ArrowRight');
    act(() => vi.advanceTimersByTime(151));
    expect(useEditorStore.getState().previewOverride?.exposure).toBe(0.02);
    expect(useEditorStore.getState().adjustments.exposure).toBe(0);
    expect(useEditorStore.getState().history).toHaveLength(1);
    key('Escape');
    expect(useEditorStore.getState().previewOverride).toBeNull();
    expect(useEditorStore.getState().history).toHaveLength(1);
  });
  it('commits separate immediate commands as separate Undo actions', () => {
    open();
    type('exposure 0.7');
    key('Enter');
    open();
    type('contrast 20');
    key('Enter');
    expect(useEditorStore.getState().history).toHaveLength(3);
    act(() => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 0.7, contrast: 0 });
  });
  it('does not replace a concurrent edit with a stale preview', () => {
    open();
    type('exposure 0.7');
    act(() => vi.advanceTimersByTime(151));
    const next = { ...useEditorStore.getState().adjustments, contrast: 30 };
    act(() => useEditorStore.getState().setEditor({ adjustments: next }));
    expect(container.querySelector('[role=dialog]')).toBeNull();
    expect(useEditorStore.getState().adjustments).toBe(next);
    expect(useEditorStore.getState().previewOverride).toBeNull();
  });
  it('clears only its own preview when the photo changes', () => {
    open();
    type('exposure 0.7');
    act(() => vi.advanceTimersByTime(151));
    const external = { ...INITIAL_ADJUSTMENTS, contrast: 40 };
    act(() =>
      useEditorStore.getState().setEditor({
        selectedImage: {
          path: '/owned/other.ARW',
          isReady: true,
          width: 6000,
          height: 4000,
          isRaw: true,
          thumbnailUrl: '',
          exif: null,
        } satisfies SelectedImage,
        previewOverride: external,
      }),
    );
    expect(container.querySelector('[role=dialog]')).toBeNull();
    expect(useEditorStore.getState().previewOverride).toBe(external);
  });
  it('traps Tab in the palette input and restores the prior focus', () => {
    const prior = document.createElement('button');
    document.body.appendChild(prior);
    prior.focus();
    open();
    key('Tab');
    expect(document.activeElement).toBe(input());
    key('Escape');
    expect(document.activeElement).toBe(prior);
    prior.remove();
  });
  it('does not open over an existing modal', () => {
    act(() => useUIStore.getState().setUI({ isImportModalOpen: true }));
    open();
    expect(container.querySelector('[role=dialog]')).toBeNull();
  });
  it('previews a tone-mapper choice and cancels without history', () => {
    open();
    type('agx');
    act(() => vi.advanceTimersByTime(151));
    expect(useEditorStore.getState().previewOverride?.toneMapper).toBe('agx');
    expect(useEditorStore.getState().adjustments.toneMapper).toBe('basic');
    key('Escape');
    expect(useEditorStore.getState().previewOverride).toBeNull();
    expect(useEditorStore.getState().history).toHaveLength(1);
  });
  it('confirming the existing tone mapper does not create an Undo step', () => {
    open();
    type('basic');
    key('Enter');
    expect(useEditorStore.getState().history).toHaveLength(1);
  });
  it('loads and previews a local preset, then commits one undoable edit', async () => {
    mockCommand(Invokes.LoadPresets, () => [
      { preset: { id: 'warm', name: 'Warm portrait', adjustments: { temperature: 12, contrast: 15 } } },
    ]);
    open();
    await act(async () => {
      await Promise.resolve();
    });
    type('Warm portrait');
    act(() => vi.advanceTimersByTime(151));
    expect(useEditorStore.getState().previewOverride).toMatchObject({ temperature: 12, contrast: 15 });
    expect(useEditorStore.getState().adjustments.temperature).toBe(0);
    key('Enter');
    expect(useEditorStore.getState().adjustments).toMatchObject({ temperature: 12, contrast: 15 });
    expect(useEditorStore.getState().history).toHaveLength(2);
    act(() => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments.temperature).toBe(0);
  });
  it('reports a Style that is already applied', async () => {
    mockCommand(Invokes.LoadPresets, () => [
      { preset: { id: 'warm-style', name: 'Warm style', presetType: 'style', adjustments: { contrast: 15 } } },
    ]);
    const info = vi.spyOn(toast, 'info').mockReturnValue('already-applied');
    open();
    await act(async () => Promise.resolve());
    type('Warm style');
    key('Enter');
    expect(useEditorStore.getState().adjustments.contrast).toBe(15);
    expect(info).not.toHaveBeenCalled();

    open();
    await act(async () => Promise.resolve());
    type('Warm style');
    key('Enter');
    expect(info).toHaveBeenCalledOnce();
    expect(info).toHaveBeenCalledWith('“Warm style” is already applied.', { toastId: 'preset-already-applied' });
    info.mockRestore();
  });

  it('shows the panel message when Styles are still loading', async () => {
    mockCommand(Invokes.LoadPresets, () => [
      { preset: { id: 'loading-style', name: 'Loading style', presetType: 'style', adjustments: { contrast: 15 } } },
    ]);
    const info = vi.spyOn(toast, 'info').mockReturnValue('loading');
    let finishLoad!: () => void;
    mockCommand(
      'load_applied_preset',
      () =>
        new Promise<null>((resolve) => {
          finishLoad = () => resolve(null);
        }),
    );
    let loading!: Promise<void>;
    await act(async () => {
      useAppliedPresetStore.setState({ records: {} });
      loading = loadAppliedPreset('/owned/test.ARW');
    });
    open();
    await act(async () => Promise.resolve());
    type('Loading style');
    try {
      key('Enter');
    } finally {
      finishLoad();
      await act(async () => loading);
    }

    expect(info).toHaveBeenCalledWith('Please wait for applied Styles to load.');
    expect(useEditorStore.getState().history).toHaveLength(1);
    info.mockRestore();
  });

  it('shows the panel message for a fourth Style', async () => {
    mockCommand(Invokes.LoadPresets, () =>
      ['One', 'Two', 'Three', 'Four'].map((name) => ({
        preset: { id: name, name, presetType: 'style', adjustments: { contrast: name.length * 10 } },
      })),
    );
    const info = vi.spyOn(toast, 'info').mockReturnValue('fourth-style');
    for (const name of ['One', 'Two', 'Three']) {
      open();
      await act(async () => Promise.resolve());
      type(name);
      key('Enter');
    }
    expect(useEditorStore.getState().history).toHaveLength(4);

    open();
    await act(async () => Promise.resolve());
    type('Four');
    expect(() => key('Enter')).not.toThrow();
    expect(info).toHaveBeenCalledWith('Up to 3 Styles. Remove one first.');
    expect(useEditorStore.getState().history).toHaveLength(4);
    info.mockRestore();
  });

  it('uses the guarded shared action without executing disabled commands', () => {
    let enabled = false;
    const execute = vi.fn();
    const dispose = registerAppActions({ auto_adjustments: { available: () => enabled, execute } });
    open();
    type('auto_adjustments');
    key('Enter');
    expect(execute).not.toHaveBeenCalled();
    expect(container.querySelector('[role=dialog]')).not.toBeNull();
    enabled = true;
    type('auto adjustments');
    key('Enter');
    expect(execute).toHaveBeenCalledOnce();
    expect(container.querySelector('[role=dialog]')).toBeNull();
    dispose();
  });
  it('sets a typed crop ratio through the actual crop geometry helper', () => {
    open();
    type('crop 4:3');
    key('Enter');
    expect(useEditorStore.getState().adjustments.aspectRatio).toBeCloseTo(4 / 3);
    expect(useEditorStore.getState().adjustments.crop).not.toBeNull();
    expect(useEditorStore.getState().history).toHaveLength(2);
  });
});

it('previews and commits a selected Point Color value with one Undo', () => {
  const point = createPointColor({ lightness: 0.7, chroma: 0.1, hue: 30 }, 'picked');
  const before = { ...INITIAL_ADJUSTMENTS, pointColor: [point] };
  act(() => {
    useEditorStore.getState().resetHistory(before);
    useEditorStore.setState({ selectedPointColorId: 'picked' });
    useUIStore.setState({ activePanel: Panel.Adjustments });
  });
  open();
  type('point color hue shift 70');
  act(() => vi.advanceTimersByTime(151));
  expect(useEditorStore.getState().previewOverride?.pointColor?.[0].hueShift).toBe(70);
  expect(useEditorStore.getState().adjustments.pointColor?.[0].hueShift).toBe(0);
  key('Enter');
  expect(useEditorStore.getState().adjustments.pointColor?.[0].hueShift).toBe(70);
  expect(useEditorStore.getState().history).toHaveLength(2);
  act(() => useEditorStore.getState().undo());
  expect(useEditorStore.getState().adjustments).toEqual(before);
});
it('scopes Point Color to the selected mask and cancels on an owner change', () => {
  const point = createPointColor({ lightness: 0.7, chroma: 0.1, hue: 30 }, 'shared');
  const before = {
    ...INITIAL_ADJUSTMENTS,
    pointColor: [point],
    masks: [
      {
        id: 'local',
        name: 'Local',
        opacity: 1,
        visible: true,
        invert: false,
        subMasks: [],
        adjustments: { ...INITIAL_MASK_ADJUSTMENTS, pointColor: [point] },
      },
    ],
  };
  act(() => {
    useEditorStore.getState().resetHistory(before);
    useEditorStore.setState({ activeMaskContainerId: 'local', selectedPointColorId: 'shared' });
    useUIStore.setState({ activePanel: Panel.Masks });
  });
  open();
  type('point color saturation shift 25');
  act(() => vi.advanceTimersByTime(151));
  expect(useEditorStore.getState().previewOverride?.masks[0].adjustments.pointColor?.[0].saturationShift).toBe(25);
  expect(useEditorStore.getState().previewOverride?.pointColor?.[0].saturationShift).toBe(0);
  key('Enter');
  expect(useEditorStore.getState().adjustments.masks[0].adjustments.pointColor?.[0].saturationShift).toBe(25);
  act(() => useEditorStore.getState().undo());
  open();
  type('point color hue shift 20');
  act(() => vi.advanceTimersByTime(151));
  act(() => useEditorStore.setState({ activeMaskContainerId: null }));
  expect(container.querySelector('[role=dialog]')).toBeNull();
  expect(useEditorStore.getState().previewOverride).toBeNull();
  expect(useEditorStore.getState().adjustments).toEqual(before);
});
it('Point Color keyboard slider Escape restores pixels recipe and history without a commit', () => {
  const point = createPointColor({ lightness: 0.7, chroma: 0.1, hue: 30 }, 'picked');
  const before = { ...INITIAL_ADJUSTMENTS, pointColor: [point] };
  act(() => {
    useEditorStore.getState().resetHistory(before);
    useEditorStore.setState({ selectedPointColorId: 'picked' });
    useUIStore.setState({ activePanel: Panel.Adjustments });
  });
  open();
  type('point color hue shift');
  key('Enter');
  key('ArrowRight');
  act(() => vi.advanceTimersByTime(151));
  expect(useEditorStore.getState().previewOverride?.pointColor?.[0].hueShift).toBe(1);
  key('Escape');
  key('Escape');
  expect(useEditorStore.getState().previewOverride).toBeNull();
  expect(useEditorStore.getState().adjustments).toEqual(before);
  expect(useEditorStore.getState().history).toHaveLength(1);
});

it('does not preview or apply a preset whose camera/profile is unavailable', async () => {
  mockCommand(Invokes.LoadPresets, () => [
    {
      preset: {
        id: 'restricted',
        name: 'Restricted camera look',
        cameraModelRestriction: 'Sony A7CR',
        adjustments: { exposure: 2 },
      },
    },
  ]);
  const before = useEditorStore.getState().adjustments;
  open();
  await act(async () => {
    await Promise.resolve();
  });
  type('Restricted camera look');
  const option = container.querySelector('[role=option]')!;
  expect(option.getAttribute('aria-disabled')).toBe('true');
  expect(option.getAttribute('title')).toContain('Made only for Sony A7CR');
  act(() => vi.advanceTimersByTime(151));
  expect(useEditorStore.getState().previewOverride).toBeNull();
  key('Enter');
  expect(useEditorStore.getState().adjustments).toBe(before);
  expect(useEditorStore.getState().history).toHaveLength(1);
});
it('rechecks camera compatibility and clears a preview when metadata changes', async () => {
  mockCommand(Invokes.LoadPresets, () => [
    {
      preset: {
        id: 'restricted',
        name: 'Camera look',
        cameraModelRestriction: 'Sony A7CR',
        adjustments: { exposure: 2 },
      },
    },
  ]);
  const photo = useEditorStore.getState().selectedImage!;
  act(() => useEditorStore.setState({ selectedImage: { ...photo, exif: { Model: 'Sony A7CR' } } }));
  open();
  await act(async () => {
    await Promise.resolve();
  });
  type('Camera look');
  act(() => vi.advanceTimersByTime(151));
  expect(useEditorStore.getState().previewOverride?.exposure).toBe(2);
  act(() => useEditorStore.setState({ selectedImage: { ...photo, exif: { Model: 'Fujifilm' } } }));
  expect(useEditorStore.getState().previewOverride).toBeNull();
  key('Enter');
  expect(useEditorStore.getState().adjustments.exposure).toBe(0);
});
it('uses the browser merge semantics to retain omitted nested settings and one Undo', async () => {
  const before = {
    ...INITIAL_ADJUSTMENTS,
    hsl: { ...INITIAL_ADJUSTMENTS.hsl, reds: { ...INITIAL_ADJUSTMENTS.hsl.reds, luminance: 15 } },
  };
  act(() => useEditorStore.getState().resetHistory(before));
  mockCommand(Invokes.LoadPresets, () => [
    { preset: { id: 'partial', name: 'Partial mixer', adjustments: { hsl: { reds: { hue: 20 } } } } },
  ]);
  open();
  await act(async () => {
    await Promise.resolve();
  });
  type('Partial mixer');
  act(() => vi.advanceTimersByTime(151));
  expect(useEditorStore.getState().previewOverride?.hsl.reds).toMatchObject({ hue: 20, luminance: 15 });
  key('Enter');
  expect(useEditorStore.getState().adjustments.hsl.reds).toMatchObject({ hue: 20, luminance: 15 });
  expect(useEditorStore.getState().history).toHaveLength(2);
  act(() => useEditorStore.getState().undo());
  expect(useEditorStore.getState().adjustments).toEqual(before);
});
