import type { Adjustments, AiPatch, MaskContainer } from './adjustments';
import { Mask, type SubMask } from '../types/masks';

// Shape masks (radial, linear, rectangle, pen, polygon, brush, flow) are saved in the oriented, straightened
// frame: the image after the 90 degree steps, the flips and the fine rotation, before the crop. When
// that geometry changes, the saved numbers have to move with the photo, or the mask lands on other
// content. Rust reads them in that frame (masks/shapes.rs), so only the saved numbers change here.

export interface FrameGeometry {
  orientationSteps?: number;
  flipHorizontal?: boolean;
  flipVertical?: boolean;
  rotation?: number;
}

export interface ImageSize {
  width: number;
  height: number;
}

// x' = a x + b y + c, y' = d x + e y + f
export type Affine = [number, number, number, number, number, number];

const multiply = (p: Affine, q: Affine): Affine => [
  p[0] * q[0] + p[1] * q[3],
  p[0] * q[1] + p[1] * q[4],
  p[0] * q[2] + p[1] * q[5] + p[2],
  p[3] * q[0] + p[4] * q[3],
  p[3] * q[1] + p[4] * q[4],
  p[3] * q[2] + p[4] * q[5] + p[5],
];

const invert = ([a, b, c, d, e, f]: Affine): Affine => {
  const det = a * e - b * d;
  return [e / det, -b / det, (b * f - c * e) / det, -d / det, a / det, (c * d - a * f) / det];
};

const apply = ([a, b, c, d, e, f]: Affine, x: number, y: number) => ({ x: a * x + b * y + c, y: d * x + e * y + f });

const steps = (g: FrameGeometry) => (((g.orientationSteps || 0) % 4) + 4) % 4;

/**
 * Maps a point of the original image (pixels) to the oriented, straightened frame (pixels):
 * orient by 90 degree steps, flip, then rotate about the frame centre. This is the inverse of
 * `output_to_source` in masks/transform.rs with the scale and the crop offset removed.
 */
export const sourceToFrame = (g: FrameGeometry, image: ImageSize): Affine => {
  const { width: w, height: h } = image;
  const s = steps(g);
  const swapped = s % 2 === 1;
  const fw = swapped ? h : w;
  const fh = swapped ? w : h;
  const orient: Affine = [
    [1, 0, 0, 0, 1, 0],
    [0, -1, h, 1, 0, 0],
    [-1, 0, w, 0, -1, h],
    [0, 1, 0, -1, 0, w],
  ][s] as Affine;
  const flip: Affine = [
    g.flipHorizontal ? -1 : 1,
    0,
    g.flipHorizontal ? fw : 0,
    0,
    g.flipVertical ? -1 : 1,
    g.flipVertical ? fh : 0,
  ];
  const rad = ((g.rotation || 0) * Math.PI) / 180;
  const cos = Math.cos(rad);
  const sin = Math.sin(rad);
  const cx = fw / 2;
  const cy = fh / 2;
  const rotate: Affine = [cos, -sin, cx - cx * cos + cy * sin, sin, cos, cy - cx * sin - cy * cos];
  return multiply(rotate, multiply(flip, orient));
};

const sameGeometry = (a: FrameGeometry, b: FrameGeometry) =>
  steps(a) === steps(b) &&
  !!a.flipHorizontal === !!b.flipHorizontal &&
  !!a.flipVertical === !!b.flipVertical &&
  (a.rotation || 0) === (b.rotation || 0);

/** The map that carries a point of the old frame to where the same image content sits in the new frame. */
export const frameRemap = (from: FrameGeometry, to: FrameGeometry, image: ImageSize): Affine | null => {
  if (sameGeometry(from, to) || !(image.width > 0) || !(image.height > 0)) return null;
  const map = multiply(sourceToFrame(to, image), invert(sourceToFrame(from, image)));
  // Turn float noise (6e-17 for an exact quarter turn) into exact zeros and ones.
  return map.map((v) => (Math.abs(v) < 1e-9 ? 0 : Math.abs(v - Math.round(v)) < 1e-9 ? Math.round(v) : v)) as Affine;
};

const normalizeAngle = (degrees: number) => {
  const wrapped = ((((degrees + 180) % 360) + 360) % 360) - 180;
  return wrapped === -180 ? 180 : wrapped;
};

const mapPoint = <T extends { x: number; y: number }>(map: Affine, point: T): T => ({
  ...point,
  ...apply(map, point.x, point.y),
});

// Handles are offsets from their anchor, so only the linear part applies.
const mapVector = (map: Affine, x: number, y: number) => ({ x: map[0] * x + map[1] * y, y: map[3] * x + map[4] * y });

// A shape's own `rotation` turns its x axis (cos, sin) in image pixels, y pointing down.
const mapRotation = (map: Affine, rotation: number | undefined) => {
  const rad = ((rotation || 0) * Math.PI) / 180;
  const axis = mapVector(map, Math.cos(rad), Math.sin(rad));
  return normalizeAngle((Math.atan2(axis.y, axis.x) * 180) / Math.PI);
};

const remapShapeParameters = (type: Mask, p: Record<string, unknown>, map: Affine): Record<string, unknown> | null => {
  const num = (key: string) => (typeof p[key] === 'number' ? (p[key] as number) : undefined);
  switch (type) {
    case Mask.Radial:
    case Mask.Rectangle: {
      const cx = num('centerX');
      const cy = num('centerY');
      if (cx === undefined || cy === undefined) return null;
      const center = apply(map, cx, cy);
      return { ...p, centerX: center.x, centerY: center.y, rotation: mapRotation(map, num('rotation')) };
    }
    case Mask.Linear: {
      const [sx, sy, ex, ey] = ['startX', 'startY', 'endX', 'endY'].map(num);
      if (sx === undefined || sy === undefined || ex === undefined || ey === undefined) return null;
      const start = apply(map, sx, sy);
      // The bright side is the left of start -> end. A flip turns that over, so the end point goes
      // to the other side of start and the gradient keeps covering the same content.
      const reflected = map[0] * map[4] - map[1] * map[3] < 0;
      const along = mapVector(map, ex - sx, ey - sy);
      const sign = reflected ? -1 : 1;
      return { ...p, startX: start.x, startY: start.y, endX: start.x + sign * along.x, endY: start.y + sign * along.y };
    }
    case Mask.Pen: {
      if (!Array.isArray(p.points)) return null;
      const points = p.points.map((point) => {
        if (!point) return point;
        const anchor = mapPoint(map, point);
        const inHandle = mapVector(map, point.inX || 0, point.inY || 0);
        const outHandle = mapVector(map, point.outX || 0, point.outY || 0);
        return { ...anchor, inX: inHandle.x, inY: inHandle.y, outX: outHandle.x, outY: outHandle.y };
      });
      return { ...p, points };
    }
    case Mask.Polygon: {
      if (!Array.isArray(p.points)) return null;
      return { ...p, points: p.points.map((point) => (point ? mapPoint(map, point) : point)) };
    }
    case Mask.Brush:
    case Mask.Flow: {
      if (!Array.isArray(p.lines)) return null;
      const lines = p.lines.map((line) =>
        !line
          ? line
          : {
              ...line,
              points: Array.isArray(line.points)
                ? line.points.map((point: { x: number; y: number }) => (point ? mapPoint(map, point) : point))
                : line.points,
            },
      );
      return { ...p, lines };
    }
    default:
      return null;
  }
};

export const remapSubMask = (subMask: SubMask, map: Affine): SubMask => {
  if (!subMask.parameters || typeof subMask.parameters !== 'object') return subMask;
  const parameters = remapShapeParameters(subMask.type, subMask.parameters, map);
  return parameters ? { ...subMask, parameters } : subMask;
};

type WithSubMasks = { subMasks: Array<SubMask> };

export const remapShapeMasks = <T extends WithSubMasks>(masks: Array<T>, map: Affine): Array<T> =>
  masks.map((container) => {
    // Video looks anchor a tracked mask to a moving point; that anchor is not remapped, so leave the container as it is.
    if (!Array.isArray(container.subMasks) || (container as { track?: unknown }).track) return container;
    const subMasks = container.subMasks.map((subMask) => remapSubMask(subMask, map));
    return subMasks.some((subMask, index) => subMask !== container.subMasks[index])
      ? { ...container, subMasks }
      : container;
  });

/**
 * Keeps the shape masks (and the shapes of AI patches) on the same photo content when an edit
 * changed the orientation, flips or straighten angle without touching them itself. Anything else
 * (a preset, a reset, a mask edit) passes through unchanged.
 */
export const followGeometryChange = (prev: Adjustments, next: Adjustments, image: ImageSize | null | undefined) => {
  if (!image) return next;
  const follow = (key: 'masks' | 'aiPatches'): Partial<Adjustments> | null => {
    const list = next[key];
    if (next[key] !== prev[key] || !Array.isArray(list) || !list.length) return null;
    const map = frameRemap(prev, next, image);
    if (!map) return null;
    const moved = remapShapeMasks<MaskContainer & AiPatch>(list as Array<MaskContainer & AiPatch>, map);
    return moved.some((item, index) => item !== list[index]) ? { [key]: moved } : null;
  };
  const changes = { ...follow('masks'), ...follow('aiPatches') };
  return Object.keys(changes).length ? { ...next, ...changes } : next;
};
