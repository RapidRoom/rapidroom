import type { Crop } from 'react-image-crop';
import { toPixelCrop } from './cropUtils';

export type AfAreaState = 'selected' | 'inFocus' | 'outOfFocus';

/** A camera AF area as a fraction of the displayed (EXIF-oriented) photo; top-left origin. */
export interface AfArea {
  x: number;
  y: number;
  width: number;
  height: number;
  state: AfAreaState;
}

/** The framing edits that sit between the oriented photo and what the editor shows. */
export interface AfGeometry {
  /** Oriented photo size, before the coarse rotation. */
  width: number;
  height: number;
  orientationSteps?: number;
  flipHorizontal?: boolean;
  flipVertical?: boolean;
  /** Straighten angle in degrees, clockwise. */
  rotation?: number;
  crop?: Crop | null;
}

/** An AF area placed in the shown frame: centre and size as fractions of it, plus its tilt. */
export interface AfFrameRect {
  centerX: number;
  centerY: number;
  width: number;
  height: number;
  rotation: number;
  state: AfAreaState;
}

interface Placed {
  cx: number;
  cy: number;
  w: number;
  h: number;
  frameW: number;
  frameH: number;
}

/**
 * Follows the render order: coarse rotation, flips, straighten about the centre, crop.
 * Lens and perspective warps are not followed, so those areas are approximate.
 */
export function mapAfAreas(areas: AfArea[], geometry: AfGeometry): AfFrameRect[] {
  const { width, height } = geometry;
  if (!(width > 0 && height > 0)) return [];
  const steps = (((geometry.orientationSteps ?? 0) % 4) + 4) % 4;
  const rotation = geometry.rotation ?? 0;
  const radians = (rotation * Math.PI) / 180;
  const result: AfFrameRect[] = [];

  for (const area of areas) {
    let p: Placed = {
      cx: (area.x + area.width / 2) * width,
      cy: (area.y + area.height / 2) * height,
      w: area.width * width,
      h: area.height * height,
      frameW: width,
      frameH: height,
    };
    for (let step = 0; step < steps; step++) {
      p = { cx: p.frameH - p.cy, cy: p.cx, w: p.h, h: p.w, frameW: p.frameH, frameH: p.frameW };
    }
    if (geometry.flipHorizontal) p = { ...p, cx: p.frameW - p.cx };
    if (geometry.flipVertical) p = { ...p, cy: p.frameH - p.cy };
    if (radians % (2 * Math.PI) !== 0) {
      const dx = p.cx - p.frameW / 2;
      const dy = p.cy - p.frameH / 2;
      p = {
        ...p,
        cx: p.frameW / 2 + dx * Math.cos(radians) - dy * Math.sin(radians),
        cy: p.frameH / 2 + dx * Math.sin(radians) + dy * Math.cos(radians),
      };
    }
    const crop =
      geometry.crop?.width && geometry.crop?.height
        ? toPixelCrop(geometry.crop, p.frameW, p.frameH)
        : { x: 0, y: 0, width: p.frameW, height: p.frameH };
    const rect: AfFrameRect = {
      centerX: (p.cx - crop.x) / crop.width,
      centerY: (p.cy - crop.y) / crop.height,
      width: p.w / crop.width,
      height: p.h / crop.height,
      rotation,
      state: area.state,
    };
    const outside =
      rect.centerX + rect.width / 2 < 0 ||
      rect.centerX - rect.width / 2 > 1 ||
      rect.centerY + rect.height / 2 < 0 ||
      rect.centerY - rect.height / 2 > 1;
    if (!outside) result.push(rect);
  }
  return result;
}

export interface ViewTransform {
  positionX: number;
  positionY: number;
  scale: number;
}

export interface RenderFrame {
  offsetX: number;
  offsetY: number;
  width: number;
  height: number;
}

/** Screen box of the shown photo under the editor's zoom and pan. */
export function afFrameBox(view: ViewTransform, frame: RenderFrame) {
  return {
    left: view.positionX + frame.offsetX * view.scale,
    top: view.positionY + frame.offsetY * view.scale,
    width: frame.width * view.scale,
    height: frame.height * view.scale,
  };
}
