import type { Adjustments } from '../adjustments';
import { withKelvinWhiteBalance, withRelativeWhiteBalance } from '../whiteBalance';

export type WhiteBalancePresetId =
  'asShot' | 'daylight' | 'cloudy' | 'shade' | 'tungsten' | 'fluorescent' | 'flash' | 'custom';

export type ApplicableWhiteBalancePresetId = Exclude<WhiteBalancePresetId, 'custom'>;

export const RAW_WHITE_BALANCE_PRESETS = {
  daylight: { temperature: 5500, tint: 10 },
  cloudy: { temperature: 6500, tint: 10 },
  shade: { temperature: 7500, tint: 10 },
  tungsten: { temperature: 2850, tint: 0 },
  fluorescent: { temperature: 3800, tint: 21 },
  flash: { temperature: 5500, tint: 0 },
} as const;

export const whiteBalancePresetOptions = (isRaw: boolean): WhiteBalancePresetId[] => [
  'asShot',
  ...(isRaw ? (Object.keys(RAW_WHITE_BALANCE_PRESETS) as Array<keyof typeof RAW_WHITE_BALANCE_PRESETS>) : []),
  'custom',
];

export const activeWhiteBalancePreset = (adjustments: Adjustments): WhiteBalancePresetId => {
  if (!adjustments.whiteBalance && !adjustments.temperature && !adjustments.tint) return 'asShot';
  if (!adjustments.temperature && !adjustments.tint && adjustments.whiteBalance) {
    for (const [id, values] of Object.entries(RAW_WHITE_BALANCE_PRESETS)) {
      if (
        adjustments.whiteBalance.temperature === values.temperature &&
        adjustments.whiteBalance.tint === values.tint
      ) {
        return id as keyof typeof RAW_WHITE_BALANCE_PRESETS;
      }
    }
  }
  return 'custom';
};

export const applyWhiteBalancePreset = (
  adjustments: Adjustments,
  preset: ApplicableWhiteBalancePresetId,
): Adjustments =>
  preset === 'asShot'
    ? withRelativeWhiteBalance(adjustments, { temperature: 0, tint: 0 })
    : withKelvinWhiteBalance(adjustments, RAW_WHITE_BALANCE_PRESETS[preset]);
