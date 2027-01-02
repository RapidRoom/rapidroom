// @vitest-environment jsdom
import { createElement, act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { usePresets } from './usePresets';
import { mockCommand } from '../test/tauriMock';
import { type Preset } from '../types/editor';
import { Invokes } from '../types/invokes';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments } from '../utils/adjustments';
import { mixAdjustments } from '../utils/presetAmount';
import { usePresetCatalog } from '../store/usePresetCatalog';
import { useEditorStore } from '../store/useEditorStore';
import type { ImageDefaults, SelectedImage } from '../types/editor';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: ReturnType<typeof createRoot> | undefined;
beforeEach(() => {
  vi.useFakeTimers();
  usePresetCatalog.setState({ presets: [], isLoading: true, loaded: false });
});
afterEach(async () => {
  await act(async () => {
    await vi.runOnlyPendingTimersAsync();
    root?.unmount();
  });
  root = undefined;
  vi.useRealTimers();
});

async function mount(preset: Preset) {
  mockCommand(Invokes.LoadPresets, () => [{ preset }]);
  mockCommand(Invokes.SavePresets, () => undefined);
  const before = normalizeLoadedAdjustments({ exposure: 0 } as typeof INITIAL_ADJUSTMENTS);
  let hook!: ReturnType<typeof usePresets>;
  function Harness() {
    hook = usePresets(before);
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root!.render(createElement(Harness)));
  return { hook: () => hook, before };
}

it.each(['style', 'tool'] as const)(
  'configuring a legacy %s preset preserves its omitted eligibility and applied exposure',
  async (presetType) => {
    const preset: Preset = { id: 'legacy', name: 'Old name', adjustments: { exposure: 1 }, presetType };
    const { hook, before } = await mount(preset);
    const original = mixAdjustments(preset.adjustments, 100, before);
    let renamed!: Preset;
    await act(async () => {
      renamed = hook().configurePreset('legacy', 'New name', false, false, presetType)!;
    });
    expect(renamed.adjustments).toEqual(preset.adjustments);
    expect(mixAdjustments(renamed.adjustments, 100, before)).toEqual(original);
  },
);

it.each(['style', 'tool'] as const)('converting a legacy %s preset preserves omitted policy', async (presetType) => {
  const preset: Preset = { id: 'legacy', name: 'Legacy', adjustments: { exposure: 1 }, presetType };
  const { hook, before } = await mount(preset);
  const original = mixAdjustments(preset.adjustments, 100, before);
  let converted!: Preset;
  await act(async () => {
    converted = hook().configurePreset('legacy', 'Converted', false, false, presetType === 'style' ? 'tool' : 'style')!;
  });
  expect(converted.adjustments.baselineExposure).toBeUndefined();
  expect(converted.adjustments.cameraExposureCompensation).toBeUndefined();
  const applied = mixAdjustments(converted.adjustments, 100, before);
  expect(applied.baselineExposure).toBe(original.baselineExposure);
  expect(applied.cameraExposureCompensation).toBe(original.cameraExposureCompensation);
  expect(applied.exposure).toBe(original.exposure);
});

it.each([
  { baselineExposure: false, cameraExposureCompensation: false },
  { baselineExposure: true, cameraExposureCompensation: false },
  { baselineExposure: true, cameraExposureCompensation: true },
])('style/tool conversion retains explicitly saved policy %j even when zero Exposure is filtered', async (policy) => {
  const preset: Preset = {
    id: 'saved',
    name: 'Saved style',
    presetType: 'style',
    adjustments: { exposure: 0, ...policy },
  };
  const { hook, before } = await mount(preset);
  const original = mixAdjustments(preset.adjustments, 100, before);
  let tool!: Preset;
  await act(async () => {
    tool = hook().configurePreset('saved', 'Tool', false, false, 'tool')!;
  });
  expect(tool.adjustments).toEqual(policy);
  const appliedTool = mixAdjustments(tool.adjustments, 100, before);
  expect(appliedTool.baselineExposure).toBe(original.baselineExposure);
  expect(appliedTool.cameraExposureCompensation).toBe(original.cameraExposureCompensation);
  let style!: Preset;
  await act(async () => {
    style = hook().configurePreset('saved', 'Style again', false, false, 'style')!;
  });
  const reapplied = mixAdjustments(style.adjustments, 100, before);
  expect(reapplied.baselineExposure).toBe(original.baselineExposure);
  expect(reapplied.cameraExposureCompensation).toBe(original.cameraExposureCompensation);
  expect(reapplied.exposure).toBe(original.exposure);
});

// A raw starts with the camera match and its camera's own defaults, which are not the preset's.
function openRaw() {
  const adjustments = normalizeLoadedAdjustments({ contrast: 12, cameraMatch: true } as typeof INITIAL_ADJUSTMENTS);
  useEditorStore.setState({
    selectedImage: { path: '/a.ARW', isRaw: true } as SelectedImage,
    imageDefaults: { path: '/a.ARW', adjustments, camera: null, source: 'factory' } as unknown as ImageDefaults,
  });
}

async function convert(adjustments: Preset['adjustments'], from: 'style' | 'tool', to: 'style' | 'tool') {
  const initial = useEditorStore.getState();
  openRaw();
  try {
    const { hook } = await mount({ id: 'p', name: 'P', adjustments, presetType: from });
    let converted!: Preset;
    await act(async () => {
      converted = hook().configurePreset('p', 'P', false, false, to)!;
    });
    return converted.adjustments;
  } finally {
    useEditorStore.setState(initial, true);
  }
}

it.each([true, false])(
  'converting a preset with a raw open keeps its stored camera match (%s)',
  async (cameraMatch) => {
    // Contrast 12 is the open raw's default, not a neutral value to drop.
    const stored = { exposure: 1, contrast: 12, cameraMatch };
    expect(await convert({ ...stored, saturation: 0 }, 'style', 'tool')).toEqual(stored);
  },
);

it.each([true, false])('a tool turned into a style keeps its stored camera match (%s)', async (cameraMatch) => {
  expect((await convert({ exposure: 1, cameraMatch }, 'tool', 'style')).cameraMatch).toBe(cameraMatch);
});

const eyesOff = { exposure: 1, clarity: 0, activeTools: { basic: false, presence: false } };
it.each([
  ['style', 'tool', eyesOff, { basic: false }],
  ['tool', 'style', { exposure: 1, activeTools: { basic: false } }, { basic: false, vignette: true }],
  ['style', 'tool', { exposure: 1, clarity: 0 }, undefined],
  ['tool', 'style', { exposure: 1 }, undefined],
] as const)('converting a preset from %s to %s keeps its eyes and adds none (#1340)', async (from, to, saved, eyes) => {
  const { activeTools } = await convert(saved, from, to);
  if (eyes) expect(activeTools).toMatchObject(eyes);
  else expect(activeTools).toBeUndefined();
  if (to === 'tool') expect(activeTools).toEqual(eyes);
});

it('converting a preset in a folder keeps its eyes (#1340)', async () => {
  const preset: Preset = { id: 'p', name: 'P', presetType: 'style', adjustments: eyesOff };
  const { hook } = await mount(preset);
  const folder = { id: 'f', name: 'F', children: [preset] };
  await act(async () => usePresetCatalog.setState({ presets: [{ folder }] }));
  let converted!: Preset;
  await act(async () => void (converted = hook().configurePreset('p', 'P', false, false, 'tool')!));
  expect(converted.adjustments).toEqual({ exposure: 1, activeTools: { basic: false } });
});

it('converting a preset keeps its camera profile', async () => {
  const profile = { cameraProfile: { name: 'Camera ST', digest: 'a1' }, cameraProfileAmount: 40 };
  expect(await convert({ exposure: 1, ...profile }, 'style', 'tool')).toMatchObject(profile);
  expect(await convert({ exposure: 1, ...profile }, 'tool', 'style')).toMatchObject(profile);
});

it.each([
  ['style', 'tool'],
  ['tool', 'style'],
] as const)('converting a preset from %s to %s with a raw open adds no camera match', async (from, to) => {
  const converted = await convert({ exposure: 1 }, from, to);
  expect(converted).not.toHaveProperty('cameraMatch');
  if (to === 'style') expect(converted.contrast).toBe(INITIAL_ADJUSTMENTS.contrast);
});

it('an action from a menu that was open during a change keeps that change', async () => {
  const preset = (id: string): Preset => ({ id, name: id, adjustments: {}, presetType: 'style' });
  const { hook } = await mount(preset('a'));
  await act(async () => usePresetCatalog.setState({ presets: [...'abc'].map((id) => ({ preset: preset(id) })) }));
  const menu = hook();
  const ids = () => usePresetCatalog.getState().presets.map((item) => item.preset!.name);

  await act(async () => hook().deleteItem('a'));
  await act(async () => menu.toggleFavorite('b'));
  expect(ids()).toEqual(['b', 'c']);
  await act(async () => void menu.duplicatePreset('c'));
  expect(ids()).toEqual(['b', 'c', 'c Copy']);
  await act(async () => menu.deleteItem('c'));
  expect(ids()).toEqual(['b', 'c Copy']);
  expect(usePresetCatalog.getState().presets[0].preset!.favorite).toBe(true);
});

it('a duplicate of a Lightroom preset says what is missing, too', async () => {
  const preset: Preset = {
    id: 'lightroom',
    name: 'From Lightroom',
    adjustments: { contrast: 12 },
    description: 'By a friend',
    cameraModelRestriction: 'Sony ILCE-7C',
    leftOut: [{ key: 'cameraProfile', name: 'Camera Vivid' }],
  };
  const { hook } = await mount(preset);
  await act(async () => {
    hook().duplicatePreset('lightroom');
  });
  const copy = usePresetCatalog
    .getState()
    .presets.find((item) => item.preset && item.preset.id !== 'lightroom')!.preset!;
  const { leftOut, cameraModelRestriction, description } = preset;
  expect(copy).toMatchObject({ leftOut, cameraModelRestriction, description });
});
