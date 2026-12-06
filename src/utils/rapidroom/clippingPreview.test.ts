// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import {
  INITIAL_CLIPPING_PREVIEW_STATE,
  activeClippingPreview,
  altShowsClipping,
  applyClippingThreshold,
  clippingAttributes,
  clippingModeForSlider,
  clippingTargetForSlider,
  clippingTargetOf,
  clippingTransferTable,
  reduceClippingPreview,
  sameClippingPreview,
  thresholdChannelByte,
  WEBVIEW_JPEG_TOLERANCE,
} from './clippingPreview';

describe('clippingPreview slider mapping and DOM attributes', () => {
  it('maps Exposure, Highlights, and Whites to highlights, Shadows and Blacks to shadows, and ignores others', () => {
    expect(clippingModeForSlider('exposure')).toBe('highlights');
    expect(clippingModeForSlider('highlights')).toBe('highlights');
    expect(clippingModeForSlider('whites')).toBe('highlights');
    expect(clippingModeForSlider('shadows')).toBe('shadows');
    expect(clippingModeForSlider('blacks')).toBe('shadows');

    for (const slider of ['contrast', 'brightness', 'temperature', 'tint', 'vibrance', 'saturation', 'clarity']) {
      expect(clippingModeForSlider(slider)).toBeNull();
    }
  });

  it('reads marked controls and rejects mismatched or missing attributes', () => {
    const target = clippingTargetForSlider('whites', 'Whites');
    const attrs = clippingAttributes(target);
    const input = document.createElement('input');
    input.type = 'range';
    for (const [key, value] of Object.entries(attrs)) {
      input.setAttribute(key, value);
    }
    document.body.appendChild(input);

    expect(clippingTargetOf(input)).toEqual(target);
    expect(clippingTargetOf(document.body)).toBeNull();
    expect(clippingAttributes(null)).toEqual({});

    input.setAttribute('data-clipping-preview', 'shadows');
    expect(clippingTargetOf(input)).toBeNull();

    input.remove();
  });

  it('allows Alt and Shift+Alt, and rejects Ctrl+Alt, Meta+Alt, and AltGraph', () => {
    expect(altShowsClipping({ altKey: true, ctrlKey: false, metaKey: false })).toBe(true);
    expect(altShowsClipping({ altKey: true, ctrlKey: true, metaKey: false })).toBe(false);
    expect(altShowsClipping({ altKey: true, ctrlKey: false, metaKey: true })).toBe(false);
    expect(altShowsClipping({ altKey: false, ctrlKey: false, metaKey: false })).toBe(false);
    expect(
      altShowsClipping({
        altKey: true,
        ctrlKey: false,
        metaKey: false,
        getModifierState: (key) => key === 'AltGraph',
      }),
    ).toBe(false);
  });

  it('compares clipping targets by slider, mode, and label', () => {
    const a = clippingTargetForSlider('exposure', 'Exposure');
    expect(sameClippingPreview(a, { ...a })).toBe(true);
    expect(sameClippingPreview(a, clippingTargetForSlider('whites', 'Whites'))).toBe(false);
    expect(sameClippingPreview(null, null)).toBe(true);
  });
});

describe('clippingPreview state machine', () => {
  const exposure = clippingTargetForSlider('exposure', 'Exposure');
  const blacks = clippingTargetForSlider('blacks', 'Blacks');

  it('activates when starting a drag with Alt held and stops on Alt release or drag end', () => {
    let state = reduceClippingPreview(INITIAL_CLIPPING_PREVIEW_STATE, {
      type: 'dragStart',
      target: exposure,
      altHeld: true,
    });
    expect(activeClippingPreview(state)).toEqual(exposure);

    state = reduceClippingPreview(state, { type: 'keyUp', key: 'Alt', altHeld: false });
    expect(activeClippingPreview(state)).toBeNull();
    expect(state.dragging).toEqual(exposure);

    state = reduceClippingPreview(state, { type: 'keyDown', key: 'Alt', altHeld: true });
    expect(activeClippingPreview(state)).toEqual(exposure);

    state = reduceClippingPreview(state, { type: 'dragEnd' });
    expect(activeClippingPreview(state)).toBeNull();
    expect(state.altHeld).toBe(true);
  });

  it('activates when dragging first and pressing Alt mid-drag (Linux WM workaround)', () => {
    let state = reduceClippingPreview(INITIAL_CLIPPING_PREVIEW_STATE, {
      type: 'dragStart',
      target: blacks,
      altHeld: false,
    });
    expect(activeClippingPreview(state)).toBeNull();

    state = reduceClippingPreview(state, { type: 'keyDown', key: 'Alt', altHeld: true });
    expect(activeClippingPreview(state)).toEqual(blacks);

    state = reduceClippingPreview(state, { type: 'pointerMove', altHeld: false });
    expect(activeClippingPreview(state)).toBeNull();
  });

  it('cancels both Alt and drag state on window blur', () => {
    let state = reduceClippingPreview(INITIAL_CLIPPING_PREVIEW_STATE, {
      type: 'dragStart',
      target: exposure,
      altHeld: true,
    });
    expect(activeClippingPreview(state)).toEqual(exposure);

    state = reduceClippingPreview(state, { type: 'blur' });
    expect(state).toEqual(INITIAL_CLIPPING_PREVIEW_STATE);
    expect(activeClippingPreview(state)).toBeNull();
  });

  it('never activates on AltGraph keydown', () => {
    let state = reduceClippingPreview(INITIAL_CLIPPING_PREVIEW_STATE, {
      type: 'dragStart',
      target: exposure,
      altHeld: false,
    });
    state = reduceClippingPreview(state, { type: 'keyDown', key: 'AltGraph', altHeld: true });
    expect(activeClippingPreview(state)).toBeNull();
  });
});

describe('applyClippingThreshold', () => {
  it('thresholds a tiny RGBA buffer per channel for highlights and shadows while preserving alpha', () => {
    // 6 pixels:
    // 0: mid grey (128, 128, 128, 255) -> unclipped in both
    // 1: R clipped, B crushed (255, 128, 0, 200) -> highlights: red, shadows: yellow
    // 2: R+G clipped (255, 255, 128, 255) -> highlights: yellow, shadows: white
    // 3: all three clipped (255, 255, 255, 180) -> highlights: white, shadows: white
    // 4: all three crushed (0, 0, 0, 255) -> highlights: black, shadows: black
    // 5: just inside bounds (254, 1, 128, 255) -> unclipped in both
    const input = new Uint8ClampedArray([
      128, 128, 128, 255, 255, 128, 0, 200, 255, 255, 128, 255, 255, 255, 255, 180, 0, 0, 0, 255, 254, 1, 128, 255,
    ]);

    const highlights = applyClippingThreshold(input, 'highlights');
    expect(Array.from(highlights)).toEqual([
      0, 0, 0, 255, 255, 0, 0, 200, 255, 255, 0, 255, 255, 255, 255, 180, 0, 0, 0, 255, 0, 0, 0, 255,
    ]);

    const shadows = applyClippingThreshold(input, 'shadows');
    expect(Array.from(shadows)).toEqual([
      255, 255, 255, 255, 255, 255, 0, 200, 255, 255, 255, 255, 255, 255, 255, 180, 0, 0, 0, 255, 255, 255, 255, 255,
    ]);
  });

  it('builds 256-entry SVG transfer tables widened for JPEG error on the WebView path', () => {
    const hi = clippingTransferTable('highlights').split(' ');
    const lo = clippingTransferTable('shadows').split(' ');
    expect(hi).toHaveLength(256);
    expect(lo).toHaveLength(256);
    const edge = 255 - WEBVIEW_JPEG_TOLERANCE;
    for (let i = 0; i < 256; i++) {
      expect(hi[i]).toBe(i >= edge ? '1' : '0');
      expect(lo[i]).toBe(i > WEBVIEW_JPEG_TOLERANCE ? '1' : '0');
    }
    // The exact (WGPU) thresholds stay at 255 and 0.
    expect(thresholdChannelByte(254, 'highlights')).toBe(0);
    expect(thresholdChannelByte(255, 'highlights')).toBe(255);
    expect(thresholdChannelByte(0, 'shadows')).toBe(0);
    expect(thresholdChannelByte(1, 'shadows')).toBe(255);
  });
});
