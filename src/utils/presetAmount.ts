import {
  buildParametricCurvePoints,
  CROP_GEOMETRY_KEYS,
  type Adjustments,
  type Curves,
  type NestedLookCurve,
  type ParametricCurve,
} from './adjustments';
import type { Preset } from '../types/editor';
import schema from '../../rapidroom/adjustment-schema.json';
import { forPhoto, hasLightroomNumbers, type PresetPhoto } from './rapidroom/lightroomNumbers';
import { eyesOf, mergeEyes } from './rapidroom/sectionEyes';
import { normalizeLensPolicyVersion } from './lensPolicyVersion';
import { mixWhiteBalance, type WhiteBalance } from './whiteBalance';

const parameters: Record<
  string,
  { defaultType: string; uiRanges?: { minimum: number | null; maximum: number | null }[] }
> = schema.parameters;

type Point = { x: number; y: number };
const isPoint = (v: unknown): v is Point =>
  !!v &&
  typeof v === 'object' &&
  'x' in v &&
  'y' in v &&
  typeof v.x === 'number' &&
  typeof v.y === 'number' &&
  Number.isFinite(v.x) &&
  Number.isFinite(v.y);
const object = (v: unknown): Record<string, unknown> | null =>
  v !== null && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
// Match the bounded monotone Hermite evaluator used by the native renderer.
export const presetCurveY = (points: Point[], x: number): number => {
  if (points.length < 2) return x;
  if (x <= points[0].x) return points[0].y;
  if (x >= points[points.length - 1].x) return points[points.length - 1].y;
  for (let i = 0; i < points.length - 1; i++) {
    const p1 = points[i],
      p2 = points[i + 1];
    if (x > p2.x) continue;
    const p0 = points[Math.max(1, i) - 1],
      p3 = points[Math.min(i + 2, points.length - 1)];
    const before = (p1.y - p0.y) / Math.max(0.001, p1.x - p0.x);
    const current = (p2.y - p1.y) / Math.max(0.001, p2.x - p1.x);
    const after = (p3.y - p2.y) / Math.max(0.001, p3.x - p2.x);
    let m1 = i === 0 ? current : before * current <= 0 ? 0 : (before + current) / 2;
    let m2 = i + 1 === points.length - 1 ? current : current * after <= 0 ? 0 : (current + after) / 2;
    if (current !== 0) {
      const magnitude = (m1 / current) ** 2 + (m2 / current) ** 2;
      if (magnitude > 9) {
        const scale = 3 / Math.sqrt(magnitude);
        m1 *= scale;
        m2 *= scale;
      }
    }
    const dx = p2.x - p1.x;
    if (dx <= 0) return p1.y;
    const t = (x - p1.x) / dx,
      t2 = t * t,
      t3 = t2 * t;
    return Math.max(
      0,
      Math.min(
        255,
        (2 * t3 - 3 * t2 + 1) * p1.y + (t3 - 2 * t2 + t) * m1 * dx + (-2 * t3 + 3 * t2) * p2.y + (t3 - t2) * m2 * dx,
      ),
    );
  }
  return points[points.length - 1].y;
};

const DEFAULT_POINT_CURVE: Point[] = [
  { x: 0, y: 0 },
  { x: 255, y: 255 },
];

const isIdentityPointCurve = (points: Point[]): boolean =>
  points.length >= 2 && points.every((point) => point.x === point.y);

const isIdentityParametric = (settings: ParametricCurve[keyof ParametricCurve]): boolean =>
  settings.shadows === 0 &&
  settings.darks === 0 &&
  settings.lights === 0 &&
  settings.highlights === 0 &&
  settings.blackLevel === 0 &&
  settings.whiteLevel === 0;

/** Bake Lightroom's look → parametric → point order.
 * `imported` is the import marker. Native edits do not stack a stored point
 * curve, and a parametric curve with no look and an identity point curve is
 * returned as its own control points, not a 16-point resample. */
export function composeParametricCurves(
  parametric: ParametricCurve,
  pointCurves: Curves,
  nestedLookCurves: NestedLookCurve[] = [],
  imported = false,
): Curves {
  const channels = ['luma', 'red', 'green', 'blue'] as const;
  return Object.fromEntries(
    channels.map((channel) => {
      const settings = parametric[channel];
      const points = pointCurves[channel] ?? DEFAULT_POINT_CURVE;
      const looks = imported && channel === 'luma' ? nestedLookCurves : [];
      const parametricPoints = buildParametricCurvePoints(settings);
      if (isIdentityParametric(settings) && looks.length === 0) return [channel, points];
      if (looks.length === 0 && (!imported || isIdentityPointCurve(points))) return [channel, parametricPoints];

      const combined = Array.from({ length: 16 }, (_, index) => {
        const x = Math.round((index * 255) / 15);
        let input = x;
        for (const look of looks) {
          const amount = Math.max(0, look.amount);
          input += amount * (presetCurveY(look.points, input) - input);
        }
        const y = presetCurveY(points, presetCurveY(parametricPoints, input));
        return { x, y: Math.round(y) };
      });
      return [channel, combined];
    }),
  ) as Curves;
}

// A neutral wheel's hue is invisible: preserve the coloured wheel while its
// saturation fades. Two coloured wheels travel along the shortest hue arc.
const blendGradingHue = (
  target: Record<string, unknown>,
  source: Record<string, unknown>,
  fraction: number,
): unknown => {
  const to = target.hue;
  const from = source.hue;
  if (typeof to !== 'number' || !Number.isFinite(to)) return from;
  if (typeof from !== 'number' || !Number.isFinite(from) || source.saturation === 0) return to;
  if (target.saturation === 0) return from;
  const delta = ((to - from + 540) % 360) - 180;
  return (((from + delta * fraction) % 360) + 360) % 360;
};

export function mixAdjustments(
  preset: Partial<Adjustments>,
  amount: number,
  before: Adjustments,
  asShot?: WhiteBalance | null,
): Partial<Adjustments> {
  const fraction = Math.max(0, Math.min(200, Number.isFinite(amount) ? amount : 100)) / 100;
  if (fraction === 0) return before;
  const blend = (target: unknown, source: unknown, path: string): unknown => {
    if (typeof target === 'number') {
      if (!Number.isFinite(target)) return source;
      const value =
        typeof source === 'number' && Number.isFinite(source) ? source + (target - source) * fraction : target;
      const range = parameters[path]?.uiRanges?.[0];
      return range ? Math.max(range.minimum ?? -Infinity, Math.min(range.maximum ?? Infinity, value)) : value;
    }
    if (Array.isArray(target)) {
      if (target.length && target.every(isPoint) && Array.isArray(source) && source.length && source.every(isPoint)) {
        if (fraction === 1) return target;
        const knots = [...new Set([...target, ...source].map((p) => p.x))].sort((a, b) => a - b);
        // Keep both endpoints and at most sixteen knots, matching the GPU representation.
        const xs =
          knots.length <= 16
            ? knots
            : Array.from({ length: 16 }, (_, i) => knots[Math.round((i * (knots.length - 1)) / 15)]);
        return xs.map((x) => ({
          x,
          y: Math.max(
            0,
            Math.min(255, presetCurveY(source, x) + (presetCurveY(target, x) - presetCurveY(source, x)) * fraction),
          ),
        }));
      }
      return target;
    }
    const targetObject = object(target);
    if (targetObject) {
      const sourceObject = object(source) ?? {};
      return Object.fromEntries(
        Object.entries({ ...sourceObject, ...targetObject }).map(([key, value]) => [
          key,
          key in targetObject
            ? key === 'hue' && /^colorGrading\.(shadows|midtones|highlights|global)$/.test(path)
              ? blendGradingHue(targetObject, sourceObject, fraction)
              : blend(value, sourceObject[key], path ? `${path}.${key}` : key)
            : value,
        ]),
      );
    }
    return target;
  };
  const imported = preset.importedLightroomCurves ?? before.importedLightroomCurves;
  const hasRetainedLook = imported && (before.nestedLookCurves?.length ?? 0) > 0;
  const pointSource =
    before.curveMode === 'parametric' || hasRetainedLook ? (before.pointCurves ?? before.curves) : before.curves;
  const baseline = imported ? { ...before, pointCurves: pointSource } : before;
  const result = blend(preset, baseline, '') as Partial<Adjustments>;
  // A part of a crop or of a rotation is another crop, not a weaker one.
  for (const key of CROP_GEOMETRY_KEYS) if (key in preset) Object.assign(result, { [key]: preset[key] });
  const startWhiteBalance = before.whiteBalance ?? asShot;
  if (preset.whiteBalance && startWhiteBalance)
    result.whiteBalance = mixWhiteBalance(startWhiteBalance, preset.whiteBalance, fraction);
  if (preset.lutPath) result.lutIntensity = Math.min(100, (preset.lutIntensity ?? 100) * fraction);
  // A photo without Match Camera or a profile has none of it, whatever amount is stored beside the switch.
  if (preset.cameraMatch && !before.cameraMatch && preset.cameraMatchAmount !== undefined)
    result.cameraMatchAmount = Math.min(100, preset.cameraMatchAmount * fraction);
  if (preset.cameraProfile && !before.cameraProfile && preset.cameraProfileAmount !== undefined)
    result.cameraProfileAmount = Math.min(100, preset.cameraProfileAmount * fraction);
  if (imported && preset.curveMode === 'parametric' && preset.parametricCurve && result.parametricCurve) {
    const pointCurves = preset.pointCurves ? (result.pointCurves ?? pointSource) : pointSource;
    result.pointCurves = pointCurves;
    result.curveMode = 'parametric';
    result.importedLightroomCurves = true;
    result.curves = composeParametricCurves(
      result.parametricCurve,
      pointCurves as Curves,
      result.nestedLookCurves ?? before.nestedLookCurves,
      true,
    );
  }
  if (preset.exposure !== undefined && preset.cameraExposureCompensation === undefined) {
    result.cameraExposureCompensation = false;
  }
  // A section that the preset sets shows, unless it was saved with the section switched off.
  const activeTools = mergeEyes(before, eyesOf(preset));
  if (activeTools === before.activeTools) delete result.activeTools;
  else result.activeTools = activeTools;
  // How too strong colours are made to fit belongs to the photo, not to the look.
  if ('colorFitVersion' in result) result.colorFitVersion = before.colorFitVersion ?? 0;
  return normalizeLensPolicyVersion(result, preset, before, fraction * 100);
}

// Style masks are additions to the existing edit. Templates use unit image
// coordinates; the saved edit always receives ordinary editable pixel geometry.
export function mixPresetAdjustments(
  preset: Pick<Preset, 'adjustments' | 'presetType'>,
  amount: number,
  before: Adjustments,
  imageSize: PresetPhoto | null,
  asShot: WhiteBalance | null | undefined = hasLightroomNumbers(preset) ? imageSize?.asShotWhiteBalance : undefined,
): Partial<Adjustments> {
  const mixed = mixAdjustments(forPhoto(preset.adjustments, imageSize, amount), amount, before, asShot);
  if (mixed === before || preset.presetType !== 'style' || !preset.adjustments.masks?.length) return mixed;
  const fraction = Math.max(0, Math.min(200, Number.isFinite(amount) ? amount : 100)) / 100;
  const ids = new Set((before.masks ?? []).flatMap((mask) => [mask.id, ...mask.subMasks.map((subMask) => subMask.id)]));
  const uniqueId = (baseId: string) => {
    let id = baseId;
    for (let suffix = 1; ids.has(id); suffix++) id = `${baseId}:${suffix}`;
    ids.add(id);
    return id;
  };
  const masks = preset.adjustments.masks.flatMap((template, index) => {
    if (
      template.relativeToImage &&
      (!imageSize ||
        !Number.isFinite(imageSize.width) ||
        !Number.isFinite(imageSize.height) ||
        imageSize.width <= 0 ||
        imageSize.height <= 0)
    )
      return [];
    const { relativeToImage, ...mask } = template;
    const baseId = typeof mask.id === 'string' ? mask.id : `style-mask-${index}`;
    const id = uniqueId(baseId);
    return [
      {
        ...mask,
        id,
        opacity: Math.min(100, Math.max(0, (template.opacity ?? 100) * fraction)),
        subMasks: template.subMasks.map((subMask, subIndex) => {
          const id = uniqueId(subMask.id ?? `${baseId}:component-${subIndex}`);
          if (!relativeToImage || !imageSize || !['radial', 'linear'].includes(subMask.type)) return { ...subMask, id };
          const parameters = { ...subMask.parameters };
          for (const key of ['centerX', 'radiusX', 'startX', 'endX'] as const) {
            const value = parameters[key];
            if (typeof value === 'number') parameters[key] = value * imageSize.width;
          }
          for (const key of ['centerY', 'radiusY', 'startY', 'endY'] as const) {
            const value = parameters[key];
            if (typeof value === 'number') parameters[key] = value * imageSize.height;
          }
          return { ...subMask, id, parameters };
        }),
      },
    ];
  });
  return { ...mixed, masks: [...(before.masks ?? []), ...masks] };
}
