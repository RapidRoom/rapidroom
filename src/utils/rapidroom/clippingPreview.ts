// Alt-drag clipping preview (issue #800), inspired by Lightroom Classic and
// RAWmakase v0.12 (`pch/rawmakase@0170c9c99395265da27c0d0ca5f93db7d367b9aa`, MIT).
//
// Holding Alt while dragging Exposure, Highlights, or Whites shows highlight
// clipping (black where unclipped, per-channel colour where clipped at the top,
// white where all three clip). Holding Alt while dragging Shadows or Blacks
// shows shadow crushing (white where uncrushed, per-channel colour / black
// where channels hit 0). Display-only: never mutates adjustments, history,
// sidecars, thumbnails, or exports.

export type ClippingPreviewMode = 'highlights' | 'shadows';

export type ClippingPreviewSlider = 'exposure' | 'highlights' | 'whites' | 'shadows' | 'blacks';

export interface ClippingPreviewTarget {
  slider: ClippingPreviewSlider;
  mode: ClippingPreviewMode;
  label: string;
}

// Match RapidRoom's existing clipping thresholds in `src-tauri/src/shaders/shader.wgsl`.
export const HIGHLIGHT_CLIP_THRESHOLD = 0.998;
export const SHADOW_CLIP_THRESHOLD = 0.002;

const MODE_ATTRIBUTE = 'data-clipping-preview';
const SLIDER_ATTRIBUTE = 'data-clipping-slider';
const LABEL_ATTRIBUTE = 'data-clipping-label';

const SLIDER_MODES: Record<ClippingPreviewSlider, ClippingPreviewMode> = {
  exposure: 'highlights',
  highlights: 'highlights',
  whites: 'highlights',
  shadows: 'shadows',
  blacks: 'shadows',
};

export const clippingModeForSlider = (slider: string): ClippingPreviewMode | null =>
  Object.prototype.hasOwnProperty.call(SLIDER_MODES, slider) ? SLIDER_MODES[slider as ClippingPreviewSlider] : null;

export const clippingTargetForSlider = (slider: ClippingPreviewSlider, label: string): ClippingPreviewTarget => ({
  slider,
  mode: SLIDER_MODES[slider],
  label,
});

export const clippingAttributes = (target?: ClippingPreviewTarget | null): Record<string, string> =>
  target
    ? {
        [MODE_ATTRIBUTE]: target.mode,
        [SLIDER_ATTRIBUTE]: target.slider,
        [LABEL_ATTRIBUTE]: target.label,
      }
    : {};

export const clippingTargetOf = (element: EventTarget | null): ClippingPreviewTarget | null => {
  if (!(element instanceof Element)) return null;
  const host = element.closest(`[${MODE_ATTRIBUTE}]`);
  if (!host) return null;
  const slider = host.getAttribute(SLIDER_ATTRIBUTE) ?? '';
  const mode = clippingModeForSlider(slider);
  if (!mode || host.getAttribute(MODE_ATTRIBUTE) !== mode) return null;
  return {
    slider: slider as ClippingPreviewSlider,
    mode,
    label: host.getAttribute(LABEL_ATTRIBUTE) ?? '',
  };
};

export const sameClippingPreview = (a: ClippingPreviewTarget | null, b: ClippingPreviewTarget | null): boolean =>
  a === b || (!!a && !!b && a.slider === b.slider && a.mode === b.mode && a.label === b.label);

export interface ModifierEventLike {
  altKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  getModifierState?: (key: string) => boolean;
}

// Shift may be held (it is also a fine-adjustment modifier). Ctrl+Alt, Meta+Alt,
// and AltGraph stay with shortcuts and European keyboard layouts.
export const altShowsClipping = (event: ModifierEventLike): boolean =>
  event.altKey && !event.ctrlKey && !event.metaKey && !event.getModifierState?.('AltGraph');

export interface ClippingPreviewState {
  altHeld: boolean;
  dragging: ClippingPreviewTarget | null;
}

export const INITIAL_CLIPPING_PREVIEW_STATE: ClippingPreviewState = {
  altHeld: false,
  dragging: null,
};

export type ClippingPreviewAction =
  | { type: 'dragStart'; target: ClippingPreviewTarget; altHeld: boolean }
  | { type: 'dragEnd' }
  | { type: 'keyDown'; key: string; altHeld: boolean }
  | { type: 'keyUp'; key: string; altHeld: boolean }
  | { type: 'pointerMove'; altHeld: boolean }
  | { type: 'blur' };

export const activeClippingPreview = (state: ClippingPreviewState): ClippingPreviewTarget | null =>
  state.altHeld ? state.dragging : null;

export const reduceClippingPreview = (
  state: ClippingPreviewState,
  action: ClippingPreviewAction,
): ClippingPreviewState => {
  switch (action.type) {
    case 'dragStart':
      return { dragging: action.target, altHeld: action.altHeld };
    case 'dragEnd':
      return state.dragging === null ? state : { ...state, dragging: null };
    case 'keyDown':
      if (action.key === 'AltGraph') {
        return state.altHeld ? { ...state, altHeld: false } : state;
      }
      return state.altHeld === action.altHeld ? state : { ...state, altHeld: action.altHeld };
    case 'keyUp': {
      const nextAlt = action.key === 'Alt' || action.key === 'AltGraph' ? false : action.altHeld;
      return state.altHeld === nextAlt ? state : { ...state, altHeld: nextAlt };
    }
    case 'pointerMove':
      return state.altHeld === action.altHeld ? state : { ...state, altHeld: action.altHeld };
    case 'blur':
      return !state.altHeld && state.dragging === null ? state : INITIAL_CLIPPING_PREVIEW_STATE;
  }
};

export const thresholdChannelByte = (
  value: number,
  mode: ClippingPreviewMode,
  highlightThreshold = HIGHLIGHT_CLIP_THRESHOLD,
  shadowThreshold = SHADOW_CLIP_THRESHOLD,
): 0 | 255 => {
  const normalized = value / 255;
  if (mode === 'highlights') {
    return normalized >= highlightThreshold ? 255 : 0;
  }
  return normalized > shadowThreshold ? 255 : 0;
};

/**
 * Thresholds an 8-bit RGBA image buffer into Lightroom's per-channel clipping
 * preview. Alpha is preserved unchanged.
 */
export const applyClippingThreshold = (
  rgba: Uint8ClampedArray,
  mode: ClippingPreviewMode,
  out: Uint8ClampedArray = new Uint8ClampedArray(rgba.length),
  highlightThreshold = HIGHLIGHT_CLIP_THRESHOLD,
  shadowThreshold = SHADOW_CLIP_THRESHOLD,
): Uint8ClampedArray => {
  for (let i = 0; i + 3 < rgba.length; i += 4) {
    out[i] = thresholdChannelByte(rgba[i], mode, highlightThreshold, shadowThreshold);
    out[i + 1] = thresholdChannelByte(rgba[i + 1], mode, highlightThreshold, shadowThreshold);
    out[i + 2] = thresholdChannelByte(rgba[i + 2], mode, highlightThreshold, shadowThreshold);
    out[i + 3] = rgba[i + 3];
  }
  return out;
};

// The WebView preview is a decoded JPEG (quality 75-94, 4:2:0), which moves a clipped
// 255 or crushed 0 channel by a few levels; an exact threshold leaves a third or more
// of clipped pixels unmarked. The SVG table widens both ends by this many levels.
export const WEBVIEW_JPEG_TOLERANCE = 3;
const WEBVIEW_HIGHLIGHT_THRESHOLD = (255 - WEBVIEW_JPEG_TOLERANCE) / 255;
const WEBVIEW_SHADOW_THRESHOLD = WEBVIEW_JPEG_TOLERANCE / 255;

const buildTransferTable = (mode: ClippingPreviewMode): string => {
  const entries = new Array<string>(256);
  for (let i = 0; i < 256; i++) {
    const byte = thresholdChannelByte(i, mode, WEBVIEW_HIGHLIGHT_THRESHOLD, WEBVIEW_SHADOW_THRESHOLD);
    entries[i] = byte === 255 ? '1' : '0';
  }
  return entries.join(' ');
};

const TRANSFER_TABLES: Record<ClippingPreviewMode, string> = {
  highlights: buildTransferTable('highlights'),
  shadows: buildTransferTable('shadows'),
};

/**
 * 256-entry discrete SVG `<feComponentTransfer>` table, one entry per 8-bit sRGB
 * channel value (`0..255`), with `WEBVIEW_JPEG_TOLERANCE` applied at both ends.
 */
export const clippingTransferTable = (mode: ClippingPreviewMode): string => TRANSFER_TABLES[mode];
