import { describe, expect, it } from 'vitest';
import { captureAdjustments } from '../adjustmentCapture';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { mixAdjustments } from '../presetAmount';
import { withKelvinWhiteBalance, withRelativeWhiteBalance } from '../whiteBalance';
import fixture from './lightroomWhiteBalancePresets.fixture.json';
import {
  activeWhiteBalancePreset,
  applyWhiteBalancePreset,
  RAW_WHITE_BALANCE_PRESETS,
  whiteBalancePresetOptions,
} from './whiteBalancePresets';

describe('white balance presets', () => {
  it('offers fixed presets only for raw photos and hides unavailable Auto', () => {
    expect(whiteBalancePresetOptions(true)).toEqual([
      'asShot',
      'daylight',
      'cloudy',
      'shade',
      'tungsten',
      'fluorescent',
      'flash',
      'custom',
    ]);
    expect(whiteBalancePresetOptions(false)).toEqual(['asShot', 'custom']);
    expect(whiteBalancePresetOptions(true)).not.toContain('auto');
    expect(whiteBalancePresetOptions(false)).not.toContain('auto');
  });

  it.each(Object.entries(RAW_WHITE_BALANCE_PRESETS))('%s applies its absolute values', (preset, values) => {
    const adjusted = applyWhiteBalancePreset(
      { ...INITIAL_ADJUSTMENTS, temperature: 12, tint: -8, whiteBalance: { temperature: 4400, tint: -5 } },
      preset as keyof typeof RAW_WHITE_BALANCE_PRESETS,
    );

    expect(adjusted).toMatchObject({ temperature: 0, tint: 0, whiteBalance: values });
    expect(activeWhiteBalancePreset(adjusted)).toBe(preset);
  });

  it('returns Custom after either temperature or tint moves away from a preset', () => {
    const daylight = applyWhiteBalancePreset(INITIAL_ADJUSTMENTS, 'daylight');
    const kelvinMove = withKelvinWhiteBalance(daylight, { ...daylight.whiteBalance!, temperature: 5550 });
    const relativeMove = withRelativeWhiteBalance(daylight, { temperature: 4, tint: 0 });

    expect(activeWhiteBalancePreset(kelvinMove)).toBe('custom');
    expect(activeWhiteBalancePreset(relativeMove)).toBe('custom');
    expect(activeWhiteBalancePreset({ ...daylight, tint: 1 })).toBe('custom');
  });

  it('keeps a captured RAW preset exact when applied over relative white balance', () => {
    const daylight = applyWhiteBalancePreset(INITIAL_ADJUSTMENTS, 'daylight');
    const captured = captureAdjustments(daylight, ['whiteBalance', 'temperature', 'tint'], INITIAL_ADJUSTMENTS);
    const target = { ...INITIAL_ADJUSTMENTS, temperature: 12, tint: -8 };
    const applied = { ...target, ...mixAdjustments(captured, 100, target) };

    expect(applied).toMatchObject({ temperature: 0, tint: 0, whiteBalance: daylight.whiteBalance });
    expect(activeWhiteBalancePreset(applied)).toBe('daylight');
  });

  it('resets absolute and relative controls for As Shot', () => {
    const adjusted = applyWhiteBalancePreset(
      { ...INITIAL_ADJUSTMENTS, temperature: 12, tint: -8, whiteBalance: { temperature: 4400, tint: -5 } },
      'asShot',
    );

    expect(adjusted).toMatchObject({ temperature: 0, tint: 0, whiteBalance: null });
    expect(activeWhiteBalancePreset(adjusted)).toBe('asShot');
  });

  it.each(Object.entries(fixture.presets))(
    '%s matches the Lightroom importer output for the same Temperature and Tint',
    (preset, imported) => {
      const adjusted = applyWhiteBalancePreset(INITIAL_ADJUSTMENTS, preset as keyof typeof RAW_WHITE_BALANCE_PRESETS);

      expect({
        temperature: adjusted.temperature,
        tint: adjusted.tint,
        whiteBalance: adjusted.whiteBalance,
      }).toEqual(imported.adjustments);
    },
  );
});
