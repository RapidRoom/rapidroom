// The white balance of a mask: relative to the photo's (`temperature`, `tint`), or the light at
// that place in Kelvin. The renderer's half is src-tauri/src/render/rapidroom_mask_light.rs.
import { getActiveTools, isToolActive, type Adjustments, type MaskAdjustments } from '../adjustments';
import { resolveWhiteBalance, toRelativeWhiteBalance, type WhiteBalance } from '../whiteBalance';

export type MaskLightMode = 'relative' | 'absolute';

export const maskLightMode = (mask: { [key: string]: unknown }): MaskLightMode =>
  mask.whiteBalanceMode === 'absolute' && mask.whiteBalance ? 'absolute' : 'relative';

/** The white balance the photo renders with; relative masks shift it. */
export const photoWhiteBalance = (
  asShot: WhiteBalance,
  adjustments: Pick<Adjustments, 'temperature' | 'tint' | 'whiteBalance'> & Parameters<typeof getActiveTools>[0],
): WhiteBalance =>
  isToolActive(getActiveTools(adjustments), 'whiteBalance') ? resolveWhiteBalance(asShot, adjustments) : asShot;

export const withoutMaskLight = (mask: MaskAdjustments): MaskAdjustments => {
  const { whiteBalance: _light, whiteBalanceMode: _mode, ...rest } = mask;
  return rest as MaskAdjustments;
};

export const withMaskLight = (mask: MaskAdjustments, light: WhiteBalance): MaskAdjustments => ({
  ...mask,
  temperature: 0,
  tint: 0,
  whiteBalance: light,
  whiteBalanceMode: 'absolute',
});

/** Switches the mode and keeps the look, as far as the relative sliders reach. */
export const withMaskLightMode = (mask: MaskAdjustments, mode: MaskLightMode, photo: WhiteBalance): MaskAdjustments => {
  if (mode === maskLightMode(mask)) return mask;
  if (mode === 'absolute') {
    return withMaskLight(mask, resolveWhiteBalance(photo, withoutMaskLight(mask)));
  }
  return { ...withoutMaskLight(mask), ...toRelativeWhiteBalance(photo, resolveWhiteBalance(photo, mask)) };
};

export const withPickedMaskLight = (adjustments: Adjustments, maskId: string, light: WhiteBalance): Adjustments => ({
  ...adjustments,
  masks: adjustments.masks.map((mask) =>
    mask.id === maskId ? { ...mask, adjustments: withMaskLight(mask.adjustments, light) } : mask,
  ),
});

/** The keys a mask section copies: its own light, too, which the photo's sections do not know. */
export const maskSectionKeys = (keys: string[]): string[] =>
  keys.includes('whiteBalance') ? [...keys, 'whiteBalanceMode'] : keys;

const signed = (value: number): string => `${value > 0 ? '+' : ''}${value}`;

const absoluteLight = (mask: MaskAdjustments | undefined): WhiteBalance | null => {
  const light: WhiteBalance | null | undefined = mask?.whiteBalance;
  if (!mask || !light || maskLightMode(mask) === 'relative') return null;
  return { temperature: Math.round(light.temperature), tint: Math.round(light.tint) };
};

/** The History text for a changed light, or null. Short: the narrow panel cuts it after two lines. */
export const maskLightChange = (
  before: MaskAdjustments | undefined,
  after: MaskAdjustments | undefined,
): string | null => {
  const [from, to] = [absoluteLight(before), absoluteLight(after)];
  if (!to) return from ? 'White Balance Relative' : null;
  if (!from) return `White Balance ${to.temperature} K, Tint ${signed(to.tint)}`;
  const changes = [
    from.temperature !== to.temperature && `Temperature ${from.temperature} K → ${to.temperature} K`,
    from.tint !== to.tint && `Tint ${signed(from.tint)} → ${signed(to.tint)}`,
  ].filter(Boolean);
  return changes.length ? changes.join(', ') : null;
};
