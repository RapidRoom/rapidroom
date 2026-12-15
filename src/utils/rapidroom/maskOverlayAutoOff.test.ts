import { describe, expect, it } from 'vitest';
import { isMaskLookDefault, overlayHiddenAfter } from './maskOverlayAutoOff';
import { INITIAL_MASK_ADJUSTMENTS } from '../adjustments';

// Greycard's rule, from docs/guide/masks.md and the tests of greycard-ui/src/panel/mask.rs
// (`a_look_change_hides_the_overlay_and_a_shape_change_does_not`, the Opacity test) at 787755d9a8.
describe('overlayHiddenAfter', () => {
  const seen = (look: string, opacity = 100, id = 'm1') => ({ id, look, opacity });

  it('hides on every change to the sliders while the mask has an edit, and shows on reset', () => {
    expect(overlayHiddenAfter(seen('a'), seen('b'), true)).toBe(true);
    expect(overlayHiddenAfter(seen('b'), seen('c'), true)).toBe(true);
    expect(overlayHiddenAfter(seen('c'), seen('a'), false)).toBe(false);
  });

  it('hides for Opacity only when there is an edit to see', () => {
    expect(overlayHiddenAfter(seen('a', 100), seen('a', 70), false)).toBeNull();
    expect(overlayHiddenAfter(seen('b', 100), seen('b', 40), true)).toBe(true);
  });

  it('leaves the overlay when nothing of the look changed (a shape control, the toggle)', () => {
    expect(overlayHiddenAfter(seen('b'), seen('b'), true)).toBeNull();
  });

  it('shows a mask chosen or made with no edit yet, and leaves one with an edit as it is', () => {
    expect(overlayHiddenAfter(null, seen('a'), false)).toBe(false);
    expect(overlayHiddenAfter(seen('b', 100, 'm1'), seen('a', 100, 'm2'), false)).toBe(false);
    expect(overlayHiddenAfter(seen('a', 100, 'm2'), seen('b', 100, 'm1'), true)).toBeNull();
  });
});

describe('isMaskLookDefault', () => {
  it('reads a new mask, a section switched off, and an older mask missing keys as no edit', () => {
    expect(isMaskLookDefault(INITIAL_MASK_ADJUSTMENTS)).toBe(true);
    expect(isMaskLookDefault({ ...INITIAL_MASK_ADJUSTMENTS, activeTools: { basic: false } })).toBe(true);
    const { pixelateAmount: _dropped, ...older } = INITIAL_MASK_ADJUSTMENTS;
    expect(isMaskLookDefault(older as typeof INITIAL_MASK_ADJUSTMENTS)).toBe(true);
  });

  it('reads a moved slider, a curve point and a colour band as an edit', () => {
    expect(isMaskLookDefault({ ...INITIAL_MASK_ADJUSTMENTS, exposure: 0.3 })).toBe(false);
    const hsl = { ...INITIAL_MASK_ADJUSTMENTS.hsl, reds: { hue: 5, saturation: 0, luminance: 0 } };
    expect(isMaskLookDefault({ ...INITIAL_MASK_ADJUSTMENTS, hsl })).toBe(false);
    const luma = [
      { x: 0, y: 0 },
      { x: 128, y: 150 },
      { x: 255, y: 255 },
    ];
    const curves = { ...INITIAL_MASK_ADJUSTMENTS.curves, luma };
    expect(isMaskLookDefault({ ...INITIAL_MASK_ADJUSTMENTS, curves })).toBe(false);
  });
});
