import { describe, expect, it } from 'vitest';
import {
  INITIAL_ADJUSTMENTS,
  INITIAL_MASK_ADJUSTMENTS,
  INITIAL_MASK_CONTAINER,
  COPYABLE_ADJUSTMENT_KEYS,
  copyableAdjustments,
  PasteMode,
  createEditorAdjustmentsSelector,
  normalizeLoadedAdjustments,
  pastePatch,
  type Adjustments,
} from './adjustments';
import { captureAdjustments } from './adjustmentCapture';
import { sameAdjustmentValue } from './editHistory';

const normalize = (value: unknown) => normalizeLoadedAdjustments(value as Adjustments) as Adjustments;

describe('stored partial adjustment defaults', () => {
  it('fills nested mask HSL and grading without losing explicit edits', () => {
    const loaded = {
      masks: [
        {
          id: 'local',
          subMasks: [],
          adjustments: {
            exposure: 0.5,
            hsl: { yellows: { hue: 25, saturation: -20 } },
            colorGrading: { shadows: { hue: 60 }, global: { saturation: 0 }, balance: -12 },
            parametricCurve: { red: { shadows: 15 } },
          },
        },
      ],
    };
    const original = JSON.stringify(loaded);
    const mask = normalize(loaded).masks[0].adjustments;
    expect(mask.hsl.yellows).toEqual({ hue: 25, saturation: -20, luminance: 0 });
    expect(mask.hsl.blues).toEqual(INITIAL_MASK_ADJUSTMENTS.hsl.blues);
    expect(mask.colorGrading.shadows).toEqual({ hue: 60, saturation: 0, luminance: 0 });
    expect(mask.colorGrading.global).toEqual({ hue: 0, saturation: 0, luminance: 0 });
    expect(mask.colorGrading.balance).toBe(-12);
    expect(mask.parametricCurve?.red).toMatchObject({ shadows: 15, split1: 25, split2: 50, split3: 75 });
    expect(mask.exposure).toBe(0.5);
    expect(JSON.stringify(loaded)).toBe(original);
  });

  it('fills the same missing band and wheel keys globally', () => {
    const global = normalize({ hsl: { yellows: { hue: 25 } }, colorGrading: { highlights: { luminance: -8 } } });
    expect(global.hsl.yellows).toEqual({ hue: 25, saturation: 0, luminance: 0 });
    expect(global.colorGrading.highlights).toEqual({ hue: 0, saturation: 0, luminance: -8 });
  });

  it('keeps default objects independent across masks, globals and later loads', () => {
    const result = normalize({ masks: [{ id: 'one' }, { id: 'two' }] });
    result.masks[0].adjustments.hsl.yellows.hue = 99;
    result.masks[0].adjustments.colorGrading.shadows.saturation = 99;
    result.hsl.reds.luminance = -99;
    expect(result.masks[1].adjustments.hsl.yellows.hue).toBe(0);
    expect(result.masks[1].adjustments.colorGrading.shadows.saturation).toBe(0);
    expect(INITIAL_MASK_ADJUSTMENTS.hsl.yellows.hue).toBe(0);
    expect(INITIAL_ADJUSTMENTS.hsl.reds.luminance).toBe(0);
    expect(normalize({}).colorGrading.shadows.saturation).toBe(0);
  });

  it('preserves stored curve and sub-mask arrays instead of filling or merging array entries', () => {
    const points = [
      { x: 0, y: 10 },
      { x: 255, y: 240 },
    ];
    const result = normalize({
      masks: [
        {
          id: 'one',
          adjustments: { curves: { red: points } },
          subMasks: [{ id: 'r', type: 'radial', mode: 'intersect', parameters: { centerX: 20 } }],
        },
      ],
    });
    expect(result.masks).toHaveLength(1);
    expect(result.masks[0].adjustments.curves.red).toEqual(points);
    expect(result.masks[0].adjustments.curves.red).not.toBe(points);
    expect(result.masks[0].subMasks).toHaveLength(1);
    expect(result.masks[0].subMasks[0]).toMatchObject({ id: 'r', mode: 'intersect', parameters: { centerX: 20 } });
  });

  it('uses curves as canonical for legacy point mode with a stale default pointCurves field', () => {
    const edited = [
      { x: 0, y: 8 },
      { x: 128, y: 140 },
      { x: 255, y: 255 },
    ];
    const result = normalize({
      curveMode: 'point',
      curves: { ...INITIAL_ADJUSTMENTS.curves, luma: edited },
      pointCurves: INITIAL_ADJUSTMENTS.pointCurves,
    });
    expect(result.pointCurves!.luma).toEqual(edited);
  });

  it('preserves raw pointCurves when a point-mode Look is retained', () => {
    const look = [
      { x: 0, y: 12 },
      { x: 128, y: 165 },
      { x: 255, y: 255 },
    ];
    const raw = INITIAL_ADJUSTMENTS.pointCurves;
    const result = normalize({
      curveMode: 'point',
      curves: { ...raw, luma: look },
      pointCurves: raw,
      nestedLookCurves: [{ amount: 1, points: look }],
    });
    expect(result.pointCurves).toEqual(raw);
    expect(result.curves.luma).toEqual(look);
  });

  it('uses mask curves as canonical for legacy point mode', () => {
    const edited = [
      { x: 0, y: 8 },
      { x: 128, y: 140 },
      { x: 255, y: 255 },
    ];
    const result = normalize({
      masks: [
        {
          id: 'legacy',
          adjustments: {
            curveMode: 'point',
            curves: { ...INITIAL_ADJUSTMENTS.curves, luma: edited },
            pointCurves: INITIAL_ADJUSTMENTS.pointCurves,
          },
        },
      ],
    });
    expect(result.masks[0].adjustments.pointCurves!.luma).toEqual(edited);
  });
});

describe('stored GUI drawing placeholders (issue359)', () => {
  it('loads the actual GUI radial fixture without retaining unused line sentinels or changing its geometry', async () => {
    const fixture = (await import('../../rapidroom/validation/mcp-session-359/gui-radial-before.json')).default;
    const before = JSON.stringify(fixture.mask);
    const result = normalize({ masks: [fixture.mask] }).masks[0];
    const original = fixture.mask.subMasks[0].parameters;
    expect(result.subMasks[0].parameters).toEqual({
      centerX: original.centerX,
      centerY: original.centerY,
      radiusX: original.radiusX,
      radiusY: original.radiusY,
      rotation: original.rotation,
      feather: original.feather,
      // Upstream stamps the geometry a sub-mask was drawn for when an edit is loaded.
      anchor: expect.any(Object),
    });
    // The fixture predates motion blur and pixelate; normalization fills those keys with their defaults.
    const isAddedEffect = ([key]: [string, unknown]) =>
      key.startsWith('motionBlur') || ['pixelateAmount', 'aiDenoiseMix', 'strongColors'].includes(key);
    const entries: Array<[string, unknown]> = Object.entries(result.adjustments);
    expect(Object.fromEntries(entries.filter((entry) => !isAddedEffect(entry)))).toEqual({
      ...fixture.mask.adjustments,
      pointColor: [],
    });
    expect(Object.fromEntries(entries.filter(isAddedEffect))).toEqual({
      aiDenoiseMix: 0,
      motionBlurAmount: 0,
      motionBlurAngle: 0,
      motionBlurDepth: 50,
      motionBlurDepthEnabled: false,
      motionBlurHighlights: 30,
      motionBlurLayer: 'auto',
      motionBlurType: 'linear',
      pixelateAmount: 0,
      strongColors: 0,
    });
    expect(JSON.stringify(fixture.mask)).toBe(before);
  });
});

describe('createEditorAdjustmentsSelector', () => {
  it('reuses its result across tonal and mask tonal edits while updating on canvas and mask structure changes', () => {
    const select = createEditorAdjustmentsSelector();
    const mask = { ...INITIAL_MASK_CONTAINER, id: 'm1', name: 'Mask 1', subMasks: [] };
    const base: Adjustments = { ...INITIAL_ADJUSTMENTS, masks: [mask] };

    const initial = select(base);
    expect(select(base)).toBe(initial);

    // Global tonal edit keeps the same snapshot reference.
    const withExposure: Adjustments = { ...base, exposure: 1.25 };
    expect(select(withExposure)).toBe(initial);

    // Mask slider tonal edit keeps the same snapshot reference.
    const withMaskExposure: Adjustments = {
      ...withExposure,
      masks: [{ ...mask, adjustments: { ...mask.adjustments, exposure: 0.75 } }],
    };
    expect(select(withMaskExposure)).toBe(initial);

    // Mask structure/overlay changes produce a fresh snapshot.
    const withMaskOpacity: Adjustments = {
      ...withMaskExposure,
      masks: [{ ...withMaskExposure.masks[0], opacity: 60 }],
    };
    const afterOpacity = select(withMaskOpacity);
    expect(afterOpacity).not.toBe(initial);
    expect(afterOpacity.masks[0].opacity).toBe(60);

    // Canvas geometry edits produce a fresh snapshot.
    const withRotation: Adjustments = { ...withMaskOpacity, rotation: 4 };
    const afterRotation = select(withRotation);
    expect(afterRotation).not.toBe(afterOpacity);
    expect(afterRotation.rotation).toBe(4);
  });
});

describe('pastePatch with curves', () => {
  it('pastes the whole curve state together when only one differs from the defaults', () => {
    const copied = {
      ...INITIAL_ADJUSTMENTS,
      curves: {
        ...INITIAL_ADJUSTMENTS.curves,
        luma: [
          { x: 0, y: 0 },
          { x: 128, y: 160 },
          { x: 255, y: 255 },
        ],
      },
    };
    const patch = pastePatch(copied, INITIAL_ADJUSTMENTS, {
      mode: PasteMode.Merge,
      includedAdjustments: COPYABLE_ADJUSTMENT_KEYS,
    });
    expect(Object.keys(patch)).toEqual(
      expect.arrayContaining([
        'curves',
        'pointCurves',
        'parametricCurve',
        'curveMode',
        'nestedLookCurves',
        'importedLightroomCurves',
      ]),
    );
    expect(patch.curveMode).toBe(copied.curveMode);
    expect(patch.importedLightroomCurves).toBe(false);
    expect(patch.nestedLookCurves).toEqual([]);
  });

  it('leaves the curves alone when none of them changed', () => {
    const patch = pastePatch(INITIAL_ADJUSTMENTS, INITIAL_ADJUSTMENTS);
    expect(Object.keys(patch)).not.toContain('curves');
    expect(Object.keys(patch)).not.toContain('curveMode');
  });
});

describe('Perspective Strength', () => {
  it('survives loading, and an edit from before it gets no new key', () => {
    const guided = { enabled: true, lines: [], autoCrop: true };
    expect(normalize({ guidedPerspective: { ...guided, strength: 40 } }).guidedPerspective.strength).toBe(40);
    expect(normalize({ guidedPerspective: guided }).guidedPerspective).not.toHaveProperty('strength');
  });
});

describe('Match Camera Amount', () => {
  it('is all of it for an edit without the value', () => {
    expect(normalizeLoadedAdjustments({ cameraMatch: true } as Adjustments).cameraMatchAmount).toBe(100);
    expect(
      normalizeLoadedAdjustments({ cameraMatch: true, cameraMatchAmount: 40 } as Adjustments).cameraMatchAmount,
    ).toBe(40);
  });

  it('goes with Match Camera in copy and paste, and not to a picture that is not raw', () => {
    const source = { ...INITIAL_ADJUSTMENTS, cameraMatch: true, cameraMatchAmount: 40 };
    expect(pastePatch(copyableAdjustments(source), null)).toMatchObject({ cameraMatch: true, cameraMatchAmount: 40 });
    const other = copyableAdjustments(source, false);
    expect(other).not.toHaveProperty('cameraMatch');
    expect(other).not.toHaveProperty('cameraMatchAmount');
  });
});

describe('Camera profile', () => {
  const cameraProfile = { name: 'Camera ST', digest: 'a1' };

  it('is off, and all of it once chosen, for an edit without the values', () => {
    expect(normalizeLoadedAdjustments({ cameraMatch: true } as Adjustments)).toMatchObject({
      cameraProfile: null,
      cameraProfileAmount: 100,
    });
  });

  it('goes with copy and paste, and not to a picture that is not raw', () => {
    const source = { ...INITIAL_ADJUSTMENTS, cameraProfile, cameraProfileAmount: 40 };
    expect(pastePatch(copyableAdjustments(source), null)).toMatchObject({ cameraProfile, cameraProfileAmount: 40 });
    const other = copyableAdjustments(source, false);
    expect(other).not.toHaveProperty('cameraProfile');
    expect(other).not.toHaveProperty('cameraProfileAmount');
  });

  it('is taken away by a pasted Match Camera setting', () => {
    const source = { ...INITIAL_ADJUSTMENTS, cameraMatch: true };
    expect(pastePatch(copyableAdjustments(source), null)).toMatchObject({ cameraMatch: true, cameraProfile: null });
    expect(captureAdjustments(source, COPYABLE_ADJUSTMENT_KEYS, INITIAL_ADJUSTMENTS)).toMatchObject({
      cameraMatch: true,
      cameraProfile: null,
    });
    expect(
      captureAdjustments({ ...source, cameraMatch: false }, COPYABLE_ADJUSTMENT_KEYS, INITIAL_ADJUSTMENTS),
    ).toEqual({});
  });
});

it('reads an edit without a value as the factory value, except for the two exposure switches', () => {
  // The catalog History compares a missing value with the factory value too. It names these two
  // in EXPOSURE_POLICY_KEYS (metadata/history.rs): a third one here has to be added there.
  const read = normalizeLoadedAdjustments({ exposure: 0 } as Adjustments) as Record<string, unknown>;
  const factory = INITIAL_ADJUSTMENTS as unknown as Record<string, unknown>;
  const others = Object.keys({ ...factory, ...read }).filter((key) => !sameAdjustmentValue(read[key], factory[key]));
  expect(others.sort()).toEqual(['baselineExposure', 'cameraExposureCompensation']);
});
