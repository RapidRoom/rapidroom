import { expect, it } from 'vitest';
import { mockCommand } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import {
  CURVE_ADJUSTMENT_KEYS,
  INITIAL_ADJUSTMENTS,
  INITIAL_MASK_CONTAINER,
  normalizeLoadedAdjustments,
} from '../adjustments';
import { capturePresetEditGroups, defaultPresetEditGroups, savePresetFromEdit } from './presetFromEdit';

it('compares to the photo defaults and captures curves as one editable bundle', () => {
  const defaults = normalizeLoadedAdjustments({ ...INITIAL_ADJUSTMENTS, exposure: 1, saturation: 20 });
  const curves = {
    ...defaults.curves,
    luma: [
      { x: 0, y: 0 },
      { x: 100, y: 140 },
      { x: 255, y: 255 },
    ],
  };
  const source = {
    ...defaults,
    curves,
    pointCurves: curves,
    contrast: 12,
    shadows: -3,
    crop: { x: 5, y: 0, width: 95, height: 100, unit: '%' as const },
    masks: [{ ...INITIAL_MASK_CONTAINER, id: 'subject' }],
  };
  const changes = capturePresetEditGroups(source, defaults);
  expect([...changes.keys()]).toEqual(['tone', 'curves', 'masks', 'geometry']);
  expect(defaultPresetEditGroups(changes)).toEqual(['tone', 'curves']);
  expect(changes.get('tone')).toEqual({ contrast: 12, shadows: -3, activeTools: { basic: true } });
  expect(changes.get('curves')).toEqual({
    ...Object.fromEntries(CURVE_ADJUSTMENT_KEYS.map((key) => [key, source[key as keyof typeof source]])),
    activeTools: { curves: true },
  });
  expect(changes.get('geometry')).toEqual({ crop: source.crop });
  expect(changes.get('masks')).toEqual({ masks: source.masks });
});

it('keeps exposure and lens policy context when their numeric defaults match', () => {
  const defaults = normalizeLoadedAdjustments({ ...INITIAL_ADJUSTMENTS, exposure: 1, lensCorrectionMode: 'auto' });
  const changes = capturePresetEditGroups(
    { ...defaults, baselineExposure: false, cameraLensCorrectionVersion: 1 },
    defaults,
  );
  expect(changes.get('tone')).toEqual({
    exposure: 1,
    baselineExposure: false,
    cameraExposureCompensation: true,
    activeTools: { basic: true },
  });
  expect(changes.get('geometry')).toEqual({ lensCorrectionMode: 'auto', cameraLensCorrectionVersion: 1 });
  expect(defaultPresetEditGroups(changes)).toEqual(['tone']);
});

it('does not count the lens policy of an edit from 2.6 as a change', () => {
  const defaults = {
    ...normalizeLoadedAdjustments({ ...INITIAL_ADJUSTMENTS, lensCorrectionMode: 'auto' }),
    cameraLensCorrectionVersion: 2 as const,
  };
  const edit = { ...defaults, contrast: 12, cameraLensCorrectionVersion: 1 as const };
  expect([...capturePresetEditGroups(edit, defaults).keys()]).toEqual(['tone']);
  const withLens = { ...edit, lensDistortionAmount: 60 };
  expect(capturePresetEditGroups(withLens, defaults).get('geometry')).toEqual({
    lensDistortionAmount: 60,
    lensCorrectionMode: 'auto',
    cameraLensCorrectionVersion: 1,
  });
});

it('ignores property order when identifying a changed group', () => {
  const defaults = normalizeLoadedAdjustments(INITIAL_ADJUSTMENTS);
  const source = {
    ...defaults,
    colorGrading: Object.fromEntries(Object.entries(defaults.colorGrading).reverse()) as typeof defaults.colorGrading,
  };
  expect(capturePresetEditGroups(source, defaults).size).toBe(0);
});

it('saves the eyes of every chosen group, and of no other (#1340)', async () => {
  const activeTools = { basic: false, presence: false, vignette: false };
  const edit = { ...INITIAL_ADJUSTMENTS, contrast: 5, clarity: 5, vignetteAmount: -20, activeTools };
  const changes = capturePresetEditGroups(edit, INITIAL_ADJUSTMENTS);
  mockCommand(Invokes.LoadPresets, () => []);
  mockCommand(Invokes.SavePresets, () => null);
  const options = { name: 'Two groups', presetType: 'style' as const, folderId: null };
  const draft = { changes, isCurrent: () => true };
  const { adjustments } = await savePresetFromEdit(draft, { ...options, groups: ['tone', 'effects'] });
  expect(adjustments).toMatchObject({ contrast: 5, vignetteAmount: -20 });
  const isIn = (key: string) => key in adjustments;
  expect(adjustments.activeTools).toMatchObject({ basic: false, vignette: false });
  expect('presence' in adjustments.activeTools!).toBe(isIn('clarity'));
});
