import { describe, expect, it } from 'vitest';
import { Mask, SubMaskMode, type SubMask } from '../types/masks';
import type { Adjustments, MaskContainer } from './adjustments';
import {
  followGeometryChange,
  frameRemap,
  remapSubMask,
  sourceToFrame,
  type Affine,
  type FrameGeometry,
  type ImageSize,
} from './maskGeometry';

const IMAGE: ImageSize = { width: 6000, height: 4000 };

// `output_to_source` from src-tauri/src/masks/transform.rs, copied with scale 1 and no crop offset:
// frame point -> original image point. It is what the renderer, preview and export use.
const frameToSource = (g: FrameGeometry, image: ImageSize) => {
  const rad = ((g.rotation || 0) * Math.PI) / 180;
  const cos = Math.cos(rad);
  const sin = Math.sin(rad);
  const s = (((g.orientationSteps || 0) % 4) + 4) % 4;
  const w = s % 2 === 1 ? image.height : image.width;
  const h = s % 2 === 1 ? image.width : image.height;
  const cx = w / 2;
  const cy = h / 2;
  return (x: number, y: number) => {
    const xc = x - cx;
    const yc = y - cy;
    const xr = xc * cos + yc * sin + cx;
    const yr = -xc * sin + yc * cos + cy;
    const xf = g.flipHorizontal ? w - xr : xr;
    const yf = g.flipVertical ? h - yr : yr;
    return [
      { x: xf, y: yf },
      { x: yf, y: w - xf },
      { x: w - xf, y: h - yf },
      { x: h - yf, y: xf },
    ][s];
  };
};

const toFrame = (g: FrameGeometry, image: ImageSize) => {
  const m = sourceToFrame(g, image);
  return (x: number, y: number) => ({ x: m[0] * x + m[1] * y + m[2], y: m[3] * x + m[4] * y + m[5] });
};

let seed = 20261204;
const random = () => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed / 2 ** 32;
};
const between = (lo: number, hi: number) => lo + random() * (hi - lo);

const randomGeometry = (): FrameGeometry => ({
  orientationSteps: Math.floor(random() * 4),
  flipHorizontal: random() < 0.5,
  flipVertical: random() < 0.5,
  rotation: random() < 0.3 ? 0 : between(-45, 45),
});

// Every single-step transform the editor offers, applied on top of a base geometry.
const base: FrameGeometry = { orientationSteps: 0, flipHorizontal: false, flipVertical: false, rotation: 0 };
const OTHER_BASES: FrameGeometry[] = [
  base,
  { orientationSteps: 1, flipHorizontal: true, flipVertical: false, rotation: 7.5 },
];
const TRANSFORMS: Array<[string, (g: FrameGeometry) => FrameGeometry]> = [
  ['rotate right', (g) => ({ ...g, orientationSteps: ((g.orientationSteps || 0) + 1) % 4, rotation: 0 })],
  ['rotate left', (g) => ({ ...g, orientationSteps: ((g.orientationSteps || 0) + 3) % 4, rotation: 0 })],
  ['flip horizontal', (g) => ({ ...g, flipHorizontal: !g.flipHorizontal })],
  ['flip vertical', (g) => ({ ...g, flipVertical: !g.flipVertical })],
  ['straighten +12.5', (g) => ({ ...g, rotation: (g.rotation || 0) + 12.5 })],
  ['straighten to -30', (g) => ({ ...g, rotation: -30 })],
];

const sub = (type: Mask, parameters: Record<string, unknown>): SubMask => ({
  id: `${type}-1`,
  invert: false,
  mode: SubMaskMode.Additive,
  opacity: 100,
  parameters,
  type,
  visible: true,
});

const SHAPES: SubMask[] = [
  sub(Mask.Radial, { centerX: 3300, centerY: 1700, radiusX: 900, radiusY: 500, rotation: 25, feather: 0.4 }),
  sub(Mask.Rectangle, {
    centerX: 2500,
    centerY: 2300,
    width: 1800,
    height: 900,
    rotation: -35,
    roundness: 0.3,
    feather: 0.2,
  }),
  sub(Mask.Linear, { startX: 2000, startY: 1500, endX: 2600, endY: 2400, range: 700 }),
  sub(Mask.Pen, {
    closed: true,
    feather: 0,
    points: [
      { id: 'a', x: 1500, y: 1200, inX: -200, inY: 80, outX: 200, outY: -80 },
      { id: 'b', x: 3100, y: 1500, inX: 0, inY: -300, outX: 0, outY: 300 },
      { id: 'c', x: 2400, y: 2800, inX: 250, inY: 40, outX: -250, outY: -40 },
    ],
  }),
  sub(Mask.Polygon, {
    feather: 0,
    points: [
      { x: 3600, y: 900 },
      { x: 5200, y: 1400 },
      { x: 4700, y: 3100 },
      { x: 4100, y: 2000 },
      { x: 3300, y: 2600 },
    ],
  }),
  sub(Mask.Brush, {
    lines: [
      {
        tool: 'brush',
        brushSize: 120,
        feather: 0.5,
        points: [
          { x: 1000, y: 900 },
          { x: 1400, y: 1300 },
          { x: 2100, y: 1250 },
        ],
      },
    ],
  }),
  sub(Mask.Flow, {
    lines: [
      {
        tool: 'brush',
        brushSize: 80,
        flow: 10,
        feather: 0.5,
        points: [
          { x: 3000, y: 2000 },
          { x: 3400, y: 2600 },
        ],
      },
    ],
  }),
];

// What shapes.rs computes for one pixel, as a number that changes smoothly with position.
type Pt = { x: number; y: number };
type Params = Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any
const field: Record<string, (p: Params, pt: Pt) => number> = {
  [Mask.Radial]: (p, pt) => {
    const r = (p.rotation * Math.PI) / 180;
    const dx = pt.x - p.centerX;
    const dy = pt.y - p.centerY;
    return Math.hypot(
      (dx * Math.cos(r) + dy * Math.sin(r)) / p.radiusX,
      (-dx * Math.sin(r) + dy * Math.cos(r)) / p.radiusY,
    );
  },
  [Mask.Rectangle]: (p, pt) => {
    const r = (p.rotation * Math.PI) / 180;
    const dx = pt.x - p.centerX;
    const dy = pt.y - p.centerY;
    const qx = Math.abs(dx * Math.cos(r) + dy * Math.sin(r)) - p.width / 2;
    const qy = Math.abs(dy * Math.cos(r) - dx * Math.sin(r)) - p.height / 2;
    return Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0);
  },
  [Mask.Linear]: (p, pt) => {
    const vx = p.endX - p.startX;
    const vy = p.endY - p.startY;
    const len = Math.hypot(vx, vy);
    return ((pt.x - p.startX) * -vy + (pt.y - p.startY) * vx) / len / p.range;
  },
  [Mask.Pen]: (p, pt) => {
    const polygon: Pt[] = [];
    p.points.forEach((from: Params, index: number) => {
      const to = p.points[(index + 1) % p.points.length];
      for (let step = 0; step < 64; step++) {
        const t = step / 64;
        const u = 1 - t;
        const [a, b, c, d] = [u * u * u, 3 * u * u * t, 3 * u * t * t, t * t * t];
        polygon.push({
          x: a * from.x + b * (from.x + from.outX) + c * (to.x + to.inX) + d * to.x,
          y: a * from.y + b * (from.y + from.outY) + c * (to.y + to.inY) + d * to.y,
        });
      }
    });
    return insidePolygon(polygon, pt);
  },
  [Mask.Polygon]: (p, pt) => insidePolygon(p.points, pt),
  [Mask.Brush]: (p, pt) => strokeDistance(p, pt),
  [Mask.Flow]: (p, pt) => strokeDistance(p, pt),
};

const insidePolygon = (polygon: Pt[], pt: Pt) => {
  let inside = false;
  for (let i = 0, j = polygon.length - 1; i < polygon.length; j = i++) {
    const a = polygon[i];
    const b = polygon[j];
    if (a.y > pt.y !== b.y > pt.y && pt.x < ((b.x - a.x) * (pt.y - a.y)) / (b.y - a.y) + a.x) inside = !inside;
  }
  return inside ? 1 : 0;
};

const strokeDistance = (p: Params, pt: Pt) => {
  let best = Infinity;
  for (const line of p.lines) {
    for (let i = 0; i + 1 < line.points.length; i++) {
      const a = line.points[i];
      const b = line.points[i + 1];
      const lx = b.x - a.x;
      const ly = b.y - a.y;
      const t = Math.max(0, Math.min(1, ((pt.x - a.x) * lx + (pt.y - a.y) * ly) / (lx * lx + ly * ly)));
      best = Math.min(best, Math.hypot(pt.x - (a.x + t * lx), pt.y - (a.y + t * ly)));
    }
  }
  return best;
};

// Pen and polygon coverage is a hard 0/1, so stay away from its edge by sampling only where both sides agree
// on a margin: any point whose inside-ness differs between two nearby frames is a failure.
const sampleSources = (count: number): Pt[] =>
  Array.from({ length: count }, () => ({ x: between(0, IMAGE.width), y: between(0, IMAGE.height) }));

const expectAttached = (shape: SubMask, from: FrameGeometry, to: FrameGeometry) => {
  const map = frameRemap(from, to, IMAGE);
  if (!map) return; // an unchanged geometry has nothing to move
  const moved = remapSubMask(shape, map);
  expect(moved.type).toBe(shape.type);
  const toFromFrame = toFrame(from, IMAGE);
  const toToFrame = toFrame(to, IMAGE);
  const read = field[shape.type];
  for (const source of sampleSources(60)) {
    const before = read(shape.parameters, toFromFrame(source.x, source.y));
    const after = read(moved.parameters, toToFrame(source.x, source.y));
    expect(after).toBeCloseTo(before, shape.type === Mask.Pen || shape.type === Mask.Polygon ? 0 : 6);
  }
};

describe('frame maths', () => {
  it('sourceToFrame is the inverse of output_to_source for random geometry', () => {
    for (let i = 0; i < 500; i++) {
      const g = randomGeometry();
      const inverse = frameToSource(g, IMAGE);
      const forward = toFrame(g, IMAGE);
      const source = { x: between(0, IMAGE.width), y: between(0, IMAGE.height) };
      const frame = forward(source.x, source.y);
      const back = inverse(frame.x, frame.y);
      expect(back.x).toBeCloseTo(source.x, 6);
      expect(back.y).toBeCloseTo(source.y, 6);
    }
  });

  it('a 90 degree turn of a 6000 x 4000 photo swaps the frame size and moves the corner', () => {
    const map = frameRemap(base, { ...base, orientationSteps: 1 }, IMAGE) as Affine;
    // Top left of the landscape frame becomes the top right of the 4000 x 6000 portrait frame.
    expect([map[0] * 0 + map[1] * 0 + map[2], map[3] * 0 + map[4] * 0 + map[5]]).toEqual([4000, 0]);
  });

  it('returns no map when the geometry did not change', () => {
    expect(frameRemap(base, { ...base }, IMAGE)).toBeNull();
    expect(frameRemap({ rotation: 0 }, { orientationSteps: 4 }, IMAGE)).toBeNull();
  });
});

describe.each(SHAPES.map((shape) => [shape.type, shape] as const))('%s mask follows the photo', (_name, shape) => {
  for (const start of OTHER_BASES) {
    for (const [label, change] of TRANSFORMS) {
      it(`${label} from ${JSON.stringify(start)}`, () => expectAttached(shape, start, change(start)));
    }
  }

  it('random geometry changes', () => {
    for (let i = 0; i < 60; i++) expectAttached(shape, randomGeometry(), randomGeometry());
  });

  it('returns to the start after a change and its inverse', () => {
    const there: FrameGeometry = { orientationSteps: 3, flipHorizontal: true, flipVertical: false, rotation: -17.25 };
    const out = remapSubMask(shape, frameRemap(base, there, IMAGE) as Affine);
    const back = remapSubMask(out, frameRemap(there, base, IMAGE) as Affine);
    const read = field[shape.type];
    for (const source of sampleSources(20)) {
      expect(read(back.parameters, source)).toBeCloseTo(read(shape.parameters, source), 6);
    }
  });
});

describe('followGeometryChange', () => {
  const container = (subMasks: SubMask[]): MaskContainer =>
    ({
      id: 'm1',
      name: 'Mask',
      invert: false,
      opacity: 100,
      visible: true,
      adjustments: {},
      subMasks,
    }) as unknown as MaskContainer;
  const adjustments = (extra: Partial<Adjustments>) =>
    ({
      masks: [container(SHAPES)],
      orientationSteps: 0,
      rotation: 0,
      flipHorizontal: false,
      flipVertical: false,
      ...extra,
    }) as unknown as Adjustments;

  it('moves the shape masks when only the geometry changed', () => {
    const prev = adjustments({});
    const next = followGeometryChange(prev, { ...prev, orientationSteps: 1 }, IMAGE);
    expect(next.masks).not.toBe(prev.masks);
    expect(next.masks[0].subMasks[0].parameters.centerX).toBeCloseTo(4000 - 1700, 6);
    expect(next.masks[0].subMasks[0].parameters.centerY).toBeCloseTo(3300, 6);
    // The radial mask's own angle turns with the photo.
    expect(next.masks[0].subMasks[0].parameters.rotation).toBeCloseTo(115, 6);
  });

  it('leaves the masks alone when nothing geometric changed, the masks were edited, or the size is unknown', () => {
    const prev = adjustments({});
    const exposure = { ...prev, exposure: 1 } as Adjustments;
    expect(followGeometryChange(prev, exposure, IMAGE)).toBe(exposure);
    const edited = { ...prev, orientationSteps: 1, masks: [...prev.masks] } as Adjustments;
    expect(followGeometryChange(prev, edited, IMAGE)).toBe(edited);
    const turned = { ...prev, orientationSteps: 1 } as Adjustments;
    expect(followGeometryChange(prev, turned, null)).toBe(turned);
  });

  it('moves the shapes of AI patches too', () => {
    const patch = {
      id: 'p1',
      isLoading: false,
      invert: false,
      name: 'Patch',
      patchData: null,
      prompt: '',
      visible: true,
      subMasks: [SHAPES[0]],
    };
    const prev = adjustments({ masks: [], aiPatches: [patch] } as Partial<Adjustments>);
    const next = followGeometryChange(prev, { ...prev, flipVertical: true }, IMAGE);
    expect(next.aiPatches[0].subMasks[0].parameters.centerY).toBeCloseTo(4000 - 1700, 6);
    expect(next.aiPatches[0].subMasks[0].parameters.rotation).toBeCloseTo(-25, 6);
  });

  it('leaves tracked video masks alone, because their track anchor is not remapped', () => {
    const tracked = {
      ...container(SHAPES.slice(0, 1)),
      track: { anchor: { x: 1000, y: 700 } },
    } as unknown as MaskContainer;
    const plain = container(SHAPES.slice(0, 1));
    const prev = adjustments({ masks: [tracked, plain] });
    const next = followGeometryChange(prev, { ...prev, flipHorizontal: true } as Adjustments, IMAGE);
    expect(next.masks[0]).toBe(tracked);
    expect(next.masks[1].subMasks[0].parameters.centerX).toBeCloseTo(6000 - 3300, 6);
  });

  it('does not throw on corrupt pen or polygon points or brush lines', () => {
    const pen = sub(Mask.Pen, { closed: true, points: [null, { x: 10, y: 20, inX: 1, inY: 2, outX: 3, outY: 4 }] });
    const polygon = sub(Mask.Polygon, { points: [null, { x: 10, y: 20 }] });
    const brush = sub(Mask.Brush, { lines: [null, { tool: 'brush', brushSize: 5, points: [null, { x: 1, y: 2 }] }] });
    const prev = adjustments({ masks: [container([pen, polygon, brush])] });
    expect(() => followGeometryChange(prev, { ...prev, orientationSteps: 1 } as Adjustments, IMAGE)).not.toThrow();
  });

  it('turns polygon corners with the photo and keeps them plain corners', () => {
    const polygon = sub(Mask.Polygon, {
      feather: 0.1,
      points: [
        { x: 1000, y: 500 },
        { x: 2000, y: 500 },
        { x: 1500, y: 1500 },
      ],
    });
    const prev = adjustments({ masks: [container([polygon])] });
    const next = followGeometryChange(prev, { ...prev, orientationSteps: 1 } as Adjustments, IMAGE);
    const points = next.masks[0].subMasks[0].parameters.points;
    // A quarter turn right sends (x, y) of the 6000 x 4000 photo to (4000 - y, x).
    expect(points).toEqual([
      { x: 3500, y: 1000 },
      { x: 3500, y: 2000 },
      { x: 2500, y: 1500 },
    ]);
    expect(next.masks[0].subMasks[0].parameters.feather).toBe(0.1);
  });

  it('ignores masks that are not shapes', () => {
    const ai = sub(Mask.AiSubject, { maskDataBase64: 'abc' });
    const prev = adjustments({ masks: [container([ai])] });
    const turned = { ...prev, flipHorizontal: true } as Adjustments;
    expect(followGeometryChange(prev, turned, IMAGE)).toBe(turned);
  });
});
