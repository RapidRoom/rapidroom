import { describe, expect, it } from 'vitest';
import type { Preset } from '../../types/editor';
import { captureAdjustments } from '../adjustmentCapture';
import {
  ADJUSTMENT_SECTION_TOOLS,
  ADJUSTMENT_SECTIONS,
  COPYABLE_ADJUSTMENT_KEYS,
  INITIAL_ADJUSTMENTS,
  normalizeLoadedAdjustments,
  type Adjustments,
} from '../adjustments';
import { mixPresetAdjustments } from '../presetAmount';
import { changeStyleStack, keepManualStyleEdits, loadStyleStack } from '../styleStack';
import { capturePresetEditGroups } from './presetFromEdit';
import { changedEyes, eyesOf, mergeEyes, pastePatchOnto, withEyes } from './sectionEyes';

// #1340: the eye of a section goes along with its values.

const size = { width: 6000, height: 4000 };
const photo = (edits: Partial<Adjustments> = {}): Adjustments =>
  normalizeLoadedAdjustments({ ...structuredClone(INITIAL_ADJUSTMENTS), ...edits });
const style = (id: string, adjustments: Partial<Adjustments>): Preset => ({
  id,
  name: id,
  presetType: 'style',
  adjustments,
});

it('knows the eye of every value that one hides', () => {
  const keys = [...new Set(Object.values(ADJUSTMENT_SECTIONS).flat())];
  const withoutEye = keys.filter((key) => Object.keys(eyesOf({ [key]: 1 })).length === 0);
  // The renderer shows these whatever is switched off.
  expect(withoutEye.sort()).toEqual([
    'autoLateralCa',
    'baselineExposure',
    'cameraExposureCompensation',
    'cameraMatch',
    'cameraMatchAmount',
    'cameraProfile',
    'cameraProfileAmount',
    'toneMapper',
  ]);
  const tools = Object.values(ADJUSTMENT_SECTION_TOOLS).flatMap((list) =>
    list.flatMap(({ id, subTools }) => subTools ?? [id]),
  );
  const known = Object.keys(eyesOf(Object.fromEntries(keys.map((key) => [key, 1]))));
  expect(known.sort()).toEqual(['basic', 'curves', ...tools].sort());
  for (const key of ['crop', 'masks', 'rotation', 'lensMaker']) expect(eyesOf({ [key]: 1 })).toEqual({});
});

describe('copy and paste', () => {
  const capture = (source: Adjustments, keys = COPYABLE_ADJUSTMENT_KEYS) =>
    captureAdjustments(captureAdjustments(source, COPYABLE_ADJUSTMENT_KEYS), keys, photo());

  it('hides on the other photo what the first one hid, and leaves the other eyes alone', () => {
    const source = photo({ vignetteAmount: -40, clarity: 10, activeTools: { vignette: false, grain: false } });
    const patch = capture(source);
    expect(patch).toEqual({ vignetteAmount: -40, clarity: 10, activeTools: { vignette: false, presence: true } });
    const target = photo({ grainAmount: 20, contrast: 5, activeTools: { presence: false, basic: false } });
    expect(pastePatchOnto(target, patch)).toEqual({
      ...target,
      vignetteAmount: -40,
      clarity: 10,
      activeTools: { presence: true, basic: false, vignette: false },
    });
  });

  it('takes the eye of Strong Colors along (#1191)', () => {
    const source = photo({ strongColors: -40, activeTools: { colorPresence: false } });
    expect(capture(source)).toEqual({ strongColors: -40, activeTools: { colorPresence: false } });
  });

  it('takes no eye of values that are not chosen', () => {
    const source = photo({ vignetteAmount: -40, clarity: 10, activeTools: { vignette: false } });
    expect(capture(source, ['clarity'])).toEqual({ clarity: 10, activeTools: { presence: true } });
    expect(capture(source, ['crop', 'masks'])).toEqual({});
  });

  it('writes nothing when the eyes are as wanted already', () => {
    const target = photo();
    expect(mergeEyes(target, { basic: true, vignette: true })).toBe(target.activeTools);
    expect(mergeEyes({ sectionVisibility: { curves: false } }, { basic: true })).toEqual({ curves: false });
    expect(pastePatchOnto(target, { contrast: 3 }).activeTools).toBe(target.activeTools);
  });
});

describe('presets and Styles', () => {
  const hidden = photo({ contrast: 4, hue: 9, activeTools: { basic: false, hue: false, grain: false } });

  it('one without eyes switches on what it sets, one saved from an edit does as that edit', () => {
    const plain = mixPresetAdjustments(style('plain', { contrast: 20, clarity: 5 }), 100, hidden, size);
    expect(plain.activeTools).toEqual({ basic: true, hue: false, grain: false });
    expect(mixPresetAdjustments(style('plain', { contrast: 20 }), 0, hidden, size)).toBe(hidden);
    const saved = style('saved', { contrast: 20, clarity: 5, activeTools: { basic: true, presence: false } });
    expect(mixPresetAdjustments(saved, 30, hidden, size).activeTools).toEqual({
      basic: true,
      hue: false,
      grain: false,
      presence: false,
    });
    expect(mixPresetAdjustments(saved, 30, photo(), size).activeTools).toEqual({ presence: false });
    // Nothing to switch: the other values alone, as before.
    expect(mixPresetAdjustments(style('plain', { contrast: 20 }), 100, photo(), size)).not.toHaveProperty(
      'activeTools',
    );
  });

  it('a group of an edit takes its own eyes', () => {
    const edit = photo({ contrast: 4, vignetteAmount: -9, activeTools: { vignette: false } });
    const groups = capturePresetEditGroups(edit, photo());
    expect(groups.get('tone')).toEqual({ contrast: 4, activeTools: { basic: true } });
    expect(groups.get('effects')).toEqual({ vignetteAmount: -9, activeTools: { vignette: false } });
    const { contrast } = withEyes({ contrast: 4 }, edit);
    expect(contrast).toBe(4);
  });

  it('a Style shows when it is added, and its removal brings the eyes back', () => {
    const one = changeStyleStack(null, hidden, { preset: style('one', { contrast: 20 }), amount: 100 }, size);
    expect(one.result.activeTools).toEqual({ basic: true, hue: false, grain: false });
    // Switched off by hand: stays off with another Amount, and until a Style that sets it is added.
    const off = { ...one.result, activeTools: { ...one.result.activeTools, basic: false } };
    const half = changeStyleStack(one, off, { preset: style('one', {}), amount: 50 }, size);
    expect(half.result.activeTools.basic).toBe(false);
    const other = changeStyleStack(half, half.result, { preset: style('hue', { hue: 20 }), amount: 100 }, size);
    expect(other.result.activeTools).toEqual({ basic: false, hue: true, grain: false });
    const two = changeStyleStack(half, half.result, { preset: style('two', { shadows: 5 }), amount: 100 }, size);
    expect(two.result.activeTools).toEqual({ basic: true, hue: false, grain: false });
    const without = changeStyleStack(one, one.result, { remove: 'one' }, size);
    expect(without.result).toEqual(hidden);
  });

  it('a Style from before keeps the picture of its photo until it is changed by hand', () => {
    // Saved by 2.11.1: the Style set Basic, which stayed off.
    const entry = { presetId: 'one', name: 'one', amount: 100, adjustments: { contrast: 20 } };
    const result = { ...hidden, contrast: 20 };
    const saved = { version: 1 as const, base: hidden, entries: [entry], overrides: [], result };
    const stack = keepManualStyleEdits(loadStyleStack(saved, result), result);
    const half = changeStyleStack(stack, result, { preset: style('one', {}), amount: 50 }, size);
    expect(half.result).toMatchObject({ contrast: 12, activeTools: { basic: false } });
    // One that is saved today opens as it is.
    const today = changeStyleStack(null, hidden, { preset: style('one', { contrast: 20 }), amount: 100 }, size);
    expect(loadStyleStack(today, today.result).overrides).toEqual([]);
    const saidOff = style('off', { contrast: 20, activeTools: { basic: false } });
    const withOff = changeStyleStack(null, photo(), { preset: saidOff, amount: 100 }, size);
    expect(loadStyleStack(withOff, withOff.result).overrides).toEqual([]);
  });
});

describe('changedEyes (#1398)', () => {
  it('returns only the eyes that switched among the included keys', () => {
    const before = photo({ activeTools: { basic: false, grain: false } });
    const after = photo({ activeTools: { basic: false, grain: false, vignette: false } });
    expect(changedEyes(before, after, COPYABLE_ADJUSTMENT_KEYS)).toEqual({ vignette: false });
    expect(changedEyes(before, after, ['exposure', 'contrast'])).toEqual({});
    expect(
      changedEyes(after, photo({ activeTools: { basic: true, grain: false, vignette: false } }), ['exposure']),
    ).toEqual({
      basic: true,
    });
    expect(changedEyes(photo(), photo({ activeTools: { basic: true } }), COPYABLE_ADJUSTMENT_KEYS)).toEqual({});
    expect(
      changedEyes(
        { sectionVisibility: { curves: false } },
        photo({ activeTools: { curves: true } }),
        COPYABLE_ADJUSTMENT_KEYS,
      ),
    ).toEqual({ curves: true });
    expect(changedEyes(photo(), photo({ activeTools: { basic: false } }), ['masks', 'crop'])).toEqual({});
  });
});
