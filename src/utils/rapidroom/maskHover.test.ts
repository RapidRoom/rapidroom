import { describe, expect, it, vi } from 'vitest';
import { MaskOverlayCache, maskHoverOverlayDef, maskOverlayKey } from './maskHover';
import { INITIAL_MASK_CONTAINER } from '../adjustments';
import { Mask, SubMaskMode } from '../../types/masks';

const shape = (id: string, mode: SubMaskMode) => ({
  id,
  type: Mask.Radial,
  mode,
  invert: true,
  opacity: 40,
  visible: false,
  parameters: {},
});
const masks = [
  {
    ...INITIAL_MASK_CONTAINER,
    id: 'm1',
    invert: true,
    visible: false,
    subMasks: [shape('a', SubMaskMode.Additive), shape('b', SubMaskMode.Subtractive)],
  },
];

describe('maskHoverOverlayDef', () => {
  it('paints a hovered mask whole, even while it is switched off', () => {
    const def = maskHoverOverlayDef(masks, { containerId: 'm1', subMaskId: null })!;
    expect(def.visible).toBe(true);
    expect(def.invert).toBe(true);
    expect(def.subMasks.map((sm) => sm.id)).toEqual(['a', 'b']);
  });

  it('paints a hovered shape alone, as an added shape of an uninverted mask', () => {
    const def = maskHoverOverlayDef(masks, { containerId: 'm1', subMaskId: 'b' })!;
    expect(def.invert).toBe(false);
    expect(def.opacity).toBe(100);
    expect(def.subMasks).toHaveLength(1);
    expect(def.subMasks[0]).toMatchObject({ id: 'b', mode: SubMaskMode.Additive, visible: true, invert: true });
    expect(maskOverlayKey(def, null)).not.toBe(maskOverlayKey(masks[0], null));
  });

  it('paints nothing for a row that is gone', () => {
    expect(maskHoverOverlayDef(masks, { containerId: 'gone', subMaskId: null })).toBeNull();
    expect(maskHoverOverlayDef(masks, { containerId: 'm1', subMaskId: 'gone' })).toBeNull();
  });
});

describe('maskOverlayKey', () => {
  it('tells a hovered shape from the same one-shape mask as chosen', () => {
    const one = { ...masks[0], invert: false, opacity: 40, subMasks: [shape('a', SubMaskMode.Additive)] };
    const hover = maskHoverOverlayDef([one], { containerId: 'm1', subMaskId: 'a' })!;
    expect(maskOverlayKey(hover, null)).not.toBe(maskOverlayKey(one, null));
    const whole = maskHoverOverlayDef([one], { containerId: 'm1', subMaskId: null })!;
    expect(maskOverlayKey(hover, null)).not.toBe(maskOverlayKey(whole, null));
  });
});

describe('MaskOverlayCache', () => {
  const view = (x: number, w: number, scale = 1) => ({
    region: [x, 0, w, 1] as [number, number, number, number],
    scale,
  });

  it('serves a painted mask again for a view inside the one it was painted for', () => {
    const cache = new MaskOverlayCache(() => false, 12, vi.fn());
    cache.sync('edit');
    cache.put('k', 'blob:1', view(0, 1));
    expect(cache.get('k', view(0.2, 0.5))?.url).toBe('blob:1');
    expect(cache.get('k', view(0.2, 0.5, 2))).toBeNull();
    expect(cache.get('other', view(0.2, 0.5))).toBeNull();
  });

  it('empties when the edit changes, and lets go of every image but the one on screen', () => {
    const revoke = vi.fn();
    const cache = new MaskOverlayCache((url) => url === 'blob:shown', 12, revoke);
    cache.sync('edit 1');
    cache.put('a', 'blob:shown', view(0, 1));
    cache.put('b', 'blob:other', view(0, 1));
    cache.sync('edit 1');
    expect(cache.has('blob:other')).toBe(true);
    cache.sync('edit 2');
    expect(cache.get('a', view(0, 1))).toBeNull();
    expect(revoke.mock.calls.map(([url]) => url)).toEqual(['blob:other']);
  });

  it('keeps the last few, letting go of the oldest', () => {
    const revoke = vi.fn();
    const cache = new MaskOverlayCache(() => false, 2, revoke);
    cache.put('a', 'blob:a', view(0, 1));
    cache.put('b', 'blob:b', view(0, 1));
    cache.get('a', view(0, 1));
    cache.put('c', 'blob:c', view(0, 1));
    expect(revoke).toHaveBeenCalledWith('blob:b');
    expect(cache.has('blob:a')).toBe(true);
  });
});
