import { describe, expect, it } from 'vitest';
import { INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import { mixAdjustments } from './presetAmount';

const before = { ...INITIAL_ADJUSTMENTS } as Adjustments;
const mix = (preset: Partial<Adjustments>, amount: number, from = before, asShot = { temperature: 5000, tint: 0 }) =>
  mixAdjustments(preset, amount, from, asShot);

describe('preset amount', () => {
  it('leaves crop and rotation of the preset as they are', () => {
    const crop = { unit: '%', x: 10, y: 10, width: 80, height: 80 } as unknown as Adjustments['crop'];
    const cropped = { ...before, crop: { ...crop!, x: 0, y: 0, width: 100, height: 100 }, rotation: 0 };
    const mixed = mix({ crop, rotation: 4, exposure: 1 }, 50, cropped);
    expect(mixed).toMatchObject({ crop, rotation: 4, exposure: 0.5 });
  });

  it('mixes a Kelvin white balance from the start of the photo and keeps it in range', () => {
    const cold = { whiteBalance: { temperature: 2500, tint: 20 } };
    expect(mix(cold, 100).whiteBalance!.temperature).toBeCloseTo(2500);
    expect(mix(cold, 50).whiteBalance).toMatchObject({ temperature: expect.closeTo(3333.3, 0), tint: 10 });
    expect(mix({ whiteBalance: { temperature: 40000, tint: 140 } }, 200).whiteBalance).toEqual({
      temperature: 50000,
      tint: 150,
    });
    expect(mixAdjustments(cold, 50, before).whiteBalance).toEqual(cold.whiteBalance);
  });

  it('fades a LUT with the amount', () => {
    const lut = { lutPath: '/film.cube', lutIntensity: 60 };
    expect(mix(lut, 50).lutIntensity).toBe(30);
    expect(mix(lut, 100).lutIntensity).toBe(60);
    expect(mix(lut, 200).lutIntensity).toBe(100);
    expect(mix({ lutPath: '/film.cube' }, 50).lutIntensity).toBe(50);
  });

  it('fades Match Camera in from nothing on a photo without it', () => {
    const camera = { cameraMatch: true, cameraMatchAmount: 40 };
    const off = { ...before, cameraMatch: false, cameraMatchAmount: 100 };
    expect([10, 50, 100, 200].map((amount) => mix(camera, amount, off).cameraMatchAmount)).toEqual([4, 20, 40, 80]);
    const on = { ...off, cameraMatch: true };
    expect(mix(camera, 50, on).cameraMatchAmount).toBe(70);
  });

  it('fades a camera profile in from nothing on a photo without one', () => {
    const cameraProfile = { name: 'Camera Standard', digest: '' };
    const camera = { cameraProfile, cameraProfileAmount: 40 };
    expect([10, 50, 100, 200].map((amount) => mix(camera, amount).cameraProfileAmount)).toEqual([4, 20, 40, 80]);
    expect(mix(camera, 50, { ...before, cameraProfile }).cameraProfileAmount).toBe(70);
  });
});
