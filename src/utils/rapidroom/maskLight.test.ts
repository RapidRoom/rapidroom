import { describe, expect, it } from 'vitest';
import {
  INITIAL_ADJUSTMENTS,
  INITIAL_MASK_ADJUSTMENTS,
  INITIAL_MASK_CONTAINER,
  normalizeLoadedAdjustments,
  type Adjustments,
  type MaskAdjustments,
} from '../adjustments';
import { describeHistoryChange } from '../editHistory';
import { resolveWhiteBalance } from '../whiteBalance';
import { maskLightMode, photoWhiteBalance, withMaskLight, withMaskLightMode, withPickedMaskLight } from './maskLight';

const asShot = { temperature: 4100, tint: 6 };
const edit = (mask: Partial<MaskAdjustments>): Adjustments => ({
  ...INITIAL_ADJUSTMENTS,
  masks: [
    {
      ...INITIAL_MASK_CONTAINER,
      id: 'm1',
      name: 'Lamp',
      adjustments: { ...INITIAL_MASK_ADJUSTMENTS, ...mask } as MaskAdjustments,
    },
  ],
});

describe('mask light', () => {
  it('starts at the light the mask already renders with, and goes back to the same offsets', () => {
    const photo = photoWhiteBalance(asShot, { ...INITIAL_ADJUSTMENTS, temperature: 10, tint: 4 });
    expect(photo).toEqual(resolveWhiteBalance(asShot, { temperature: 10, tint: 4 }));

    const plain = withMaskLightMode(INITIAL_MASK_ADJUSTMENTS, 'absolute', photo);
    expect(plain.whiteBalance).toEqual(photo);

    // A Kelvin value left by an old preset is not the light this mask renders with.
    const shifted = {
      ...INITIAL_MASK_ADJUSTMENTS,
      temperature: -30,
      tint: 8,
      whiteBalance: { temperature: 9000, tint: 0 },
    };
    const absolute = withMaskLightMode(shifted, 'absolute', photo);
    expect(absolute).toMatchObject({ temperature: 0, tint: 0, whiteBalanceMode: 'absolute' });
    expect(absolute.whiteBalance).toEqual(resolveWhiteBalance(photo, { temperature: -30, tint: 8 }));

    const relative = withMaskLightMode(absolute, 'relative', photo);
    expect(relative).toEqual({ ...INITIAL_MASK_ADJUSTMENTS, temperature: -30, tint: 8 });
  });

  it('is relative while there is no light, as after an As Shot preset on the mask', () => {
    expect(maskLightMode({ whiteBalanceMode: 'absolute', whiteBalance: null })).toBe('relative');
  });

  it('uses the as-shot white balance while the photo’s own is switched off', () => {
    const adjustments = { ...INITIAL_ADJUSTMENTS, temperature: 40, activeTools: { whiteBalance: false } };
    expect(photoWhiteBalance(asShot, adjustments)).toEqual(asShot);
  });

  it('survives a sidecar round trip and adds nothing to relative masks', () => {
    const light = { temperature: 3200, tint: -4 };
    const saved = JSON.parse(JSON.stringify(withPickedMaskLight(edit({ exposure: 1 }), 'm1', light)));
    const mask = normalizeLoadedAdjustments(saved).masks[0].adjustments;
    expect(mask).toMatchObject({ exposure: 1, whiteBalance: light, whiteBalanceMode: 'absolute' });

    const old = normalizeLoadedAdjustments(edit({ temperature: 12 })).masks[0].adjustments;
    expect(old).not.toHaveProperty('whiteBalanceMode');
    expect(old).not.toHaveProperty('whiteBalance');
  });

  it('names the light in History', () => {
    const label = (before: Adjustments, after: Adjustments) => describeHistoryChange(before, after, 'user').label;
    const relative = edit({});
    const at = (temperature: number) => edit(withMaskLight(INITIAL_MASK_ADJUSTMENTS, { temperature, tint: 4 }));
    expect(label(relative, at(3200))).toBe('Lamp: White Balance 3200 K, Tint +4');
    expect(label(at(3200), at(2900))).toBe('Lamp: Temperature 3200 K → 2900 K');
    expect(label(at(3200), relative)).toBe('Lamp: White Balance Relative');
  });
});
