import { describe, expect, it } from 'vitest';
import { Mask, SubMaskMode, type RangeSample, type SubMask } from '../../types/masks';
import { captureAdjustments } from '../adjustmentCapture';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, type Adjustments } from '../adjustments';
import { createPanelSubMask } from '../maskUtils';
import { mixPresetAdjustments } from '../presetAmount';
import { capturePresetEditGroups } from './presetFromEdit';
import {
  changeRange,
  isNewRangeMask,
  shiftDragStraightens,
  lightnessOf,
  pickRange,
  rangeMarkers,
  removeRangeSample,
} from './rangeMask';

const IMAGE = { width: 6000, height: 4000 };
const fresh = (type: Mask) => createPanelSubMask(type, IMAGE, null, SubMaskMode.Additive).parameters;
const BLUE: RangeSample = { x: 100, y: 200, reference: [80, 120, 200] };
const RED: RangeSample = { x: 900, y: 300, reference: [200, 60, 50] };

describe('range masks', () => {
  it('leaves masks saved before 2.10 in the old form', () => {
    const old = { type: Mask.Color, parameters: { targetX: 10, targetY: 20, tolerance: 30 } } as SubMask;
    expect(isNewRangeMask(old)).toBe(false);
    expect(rangeMarkers(Mask.Color, old.parameters)).toEqual([{ x: 10, y: 20 }]);
    expect(isNewRangeMask({ type: Mask.Color, parameters: fresh(Mask.Color) })).toBe(true);
  });

  it('replaces the colour on a click and adds up to five with Shift', () => {
    let parameters = pickRange(Mask.Color, fresh(Mask.Color), BLUE, false)!;
    expect(parameters.isInitialDraw).toBeUndefined();
    parameters = pickRange(Mask.Color, parameters, RED, true)!;
    expect(parameters.samples).toEqual([BLUE, RED]);
    for (let i = 0; i < 3; i++) parameters = pickRange(Mask.Color, parameters, RED, true)!;
    expect(pickRange(Mask.Color, parameters, RED, true)).toBeNull();
    expect(pickRange(Mask.Color, parameters, RED, false)!.samples).toEqual([RED]);
  });

  it('keeps the colour older versions read in step with the first sample', () => {
    const both = pickRange(Mask.Color, pickRange(Mask.Color, fresh(Mask.Color), BLUE, false)!, RED, true)!;
    expect(both).toMatchObject({ targetX: 100, reference: BLUE.reference });
    const red = removeRangeSample(both, 0);
    expect(red).toMatchObject({ samples: [RED], targetX: 900, reference: RED.reference });
    // Without samples nothing is selected, in either version.
    const none = removeRangeSample(red, 0);
    expect(none).toMatchObject({ isInitialDraw: true, targetX: -10000 });
    expect('samples' in none || 'reference' in none).toBe(false);
  });

  it('selects the tones around a click, and Shift widens the range', () => {
    // sRGB 119 is CIE lightness 50.
    expect(lightnessOf([119, 119, 119])).toBeCloseTo(50, 0);
    const grey = { x: 1, y: 1, reference: [119, 119, 119] } as RangeSample;
    const mid = pickRange(Mask.Luminance, fresh(Mask.Luminance), grey, false)!;
    expect(mid).toMatchObject({ minLuminance: 40, maxLuminance: 60, minFade: 15, maxFade: 15 });
    const white = { x: 2, y: 2, reference: [255, 255, 255] } as RangeSample;
    expect(pickRange(Mask.Luminance, mid, white, true)).toMatchObject({
      minLuminance: 40,
      maxLuminance: 100,
      minFade: 15,
      maxFade: 0,
    });
    expect(pickRange(Mask.Luminance, mid, { x: 1, y: 1, reference: null }, false)).toBeNull();
  });

  it('starts a brightness mask from the bar, but not a colour mask from Refine', () => {
    expect(changeRange(Mask.Luminance, fresh(Mask.Luminance), { minLuminance: 60 }).isInitialDraw).toBeUndefined();
    expect(changeRange(Mask.Color, fresh(Mask.Color), { refine: 70 }).isInitialDraw).toBe(true);
  });

  it('keeps its values through copy and paste, presets, Styles and a saved photo', () => {
    const parameters = {
      ...pickRange(Mask.Color, pickRange(Mask.Color, fresh(Mask.Color), BLUE, false)!, RED, true)!,
      refine: 35,
    };
    const subMask = { ...createPanelSubMask(Mask.Color, IMAGE, null, SubMaskMode.Additive), parameters };
    const mask = {
      id: 'm',
      name: 'Sky',
      visible: true,
      invert: false,
      opacity: 100,
      adjustments: {},
      subMasks: [subMask],
    };
    const edit = { ...structuredClone(INITIAL_ADJUSTMENTS), masks: [mask] } as unknown as Adjustments;
    const values = (result: Partial<Adjustments> | undefined) => result?.masks?.at(-1)?.subMasks[0].parameters;

    expect(values(captureAdjustments(edit, ['masks'], INITIAL_ADJUSTMENTS))).toEqual(parameters);
    const preset = capturePresetEditGroups(edit, INITIAL_ADJUSTMENTS).get('masks')!;
    expect(values(preset)).toEqual(parameters);
    for (const presetType of ['tool', 'style'] as const) {
      const other = structuredClone(INITIAL_ADJUSTMENTS);
      expect(values(mixPresetAdjustments({ adjustments: preset, presetType }, 100, other, IMAGE))).toEqual(parameters);
    }
    // Loading adds the geometry the mask was drawn on.
    expect(values(normalizeLoadedAdjustments(structuredClone(edit)))).toMatchObject(parameters);
  });
});

it('leaves Shift to a range mask, so a slip while adding a sample does not straighten the photo', () => {
  const free = { isBrushActive: false, isCropping: false, isMasking: true, subMask: null };
  const range = (type: Mask, rangeVersion?: number) => ({ type, parameters: { rangeVersion } });
  expect(shiftDragStraightens(free)).toBe(true);
  expect(shiftDragStraightens({ ...free, subMask: range(Mask.Color, 2) })).toBe(false);
  expect(shiftDragStraightens({ ...free, subMask: range(Mask.Luminance, 2) })).toBe(false);
  // An old mask has no samples to add, and outside the panel nothing is picked.
  expect(shiftDragStraightens({ ...free, subMask: range(Mask.Color) })).toBe(true);
  expect(shiftDragStraightens({ ...free, isMasking: false, subMask: range(Mask.Color, 2) })).toBe(true);
  expect(shiftDragStraightens({ ...free, isBrushActive: true })).toBe(false);
});
