import { v4 as uuid } from 'uuid';
import type { Adjustments } from './adjustments';
import { maskLightChange, withoutMaskLight } from './rapidroom/maskLight';

export interface HistoryDetails {
  actor: 'user' | 'assistant' | 'system' | 'imported';
  id?: string;
  display?: { name: string; delta: string; value: string };
  label: string;
  changedKeys: string[];
  timestamp: number | null;
  source?: 'lightroom-catalog' | 'xmp';
}
const KEY_NAMES: Record<string, string> = {
  aiPatches: 'AI Patches',
  aspectRatio: 'Aspect Ratio',
  flipHorizontal: 'Flip Horizontal',
  flipVertical: 'Flip Vertical',
  orientationSteps: 'Rotation',
  lutPath: 'LUT',
  lutIntensity: 'LUT Intensity',
  lutData: 'LUT Data',
  lutName: 'LUT Name',
  lutSize: 'LUT Size',
  chromaticAberrationBlueYellow: 'Chromatic Aberration Blue/Yellow',
  chromaticAberrationRedCyan: 'Chromatic Aberration Red/Cyan',
  centré: 'Centré',
  centréX: 'Centré Center',
  centréY: 'Centré Center',
  aiDenoiseMix: 'AI Denoise',
  lumaNoiseReduction: 'Luma Noise Reduction',
  colorNoiseReduction: 'Color Noise Reduction',
  lensMaker: 'Lens Maker',
  lensModel: 'Lens Model',
  lensDistortionAmount: 'Lens Distortion',
  lensVignetteAmount: 'Lens Vignette',
  lensTcaAmount: 'Lens TCA',
  lensDistortionEnabled: 'Enable Lens Distortion',
  lensTcaEnabled: 'Enable Lens TCA',
  lensVignetteEnabled: 'Enable Lens Vignette',
  lensNoZoomOut: 'Lens Scale',
  transformDistortion: 'Transform Distortion',
  transformVertical: 'Transform Vertical',
  transformHorizontal: 'Transform Horizontal',
  transformRotate: 'Transform Rotate',
  transformAspect: 'Transform Aspect',
  transformScale: 'Transform Scale',
  transformXOffset: 'Transform X Offset',
  transformYOffset: 'Transform Y Offset',
  colorGrading: 'Color Grading',
  colorCalibration: 'Color Calibration',
  toneMapper: 'Tone Mapper',
  cameraMatch: 'Match Camera',
  cameraMatchAmount: 'Match Camera Amount',
  cameraProfile: 'Camera Profile',
  cameraProfileAmount: 'Camera Profile Amount',
  showClipping: 'Show Clipping',
  activeTools: 'Tool Visibility',
  flareAmount: 'Flare Amount',
  glowAmount: 'Glow Amount',
  halationAmount: 'Halation Amount',
  grainAmount: 'Grain Amount',
  grainRoughness: 'Grain Roughness',
  grainSize: 'Grain Size',
  vignetteAmount: 'Vignette Amount',
  vignetteCenterX: 'Vignette Center',
  vignetteCenterY: 'Vignette Center',
  vignetteFeather: 'Vignette Feather',
  vignetteMidpoint: 'Vignette Midpoint',
  vignetteRoundness: 'Vignette Roundness',
  dehaze: 'Dehaze',
  exposure: 'Exposure',
  blacks: 'Blacks',
  whites: 'Whites',
  shadows: 'Shadows',
  highlights: 'Highlights',
  contrast: 'Contrast',
  brightness: 'Brightness',
  clarity: 'Clarity',
  structure: 'Structure',
  sharpness: 'Sharpness',
  saturation: 'Saturation',
  strongColors: 'Strong Colors',
  temperature: 'Temperature',
  tint: 'Tint',
  vibrance: 'Vibrance',
  hsl: 'HSL',
  monochromeEnabled: 'Black & White',
  monochromeFilm: 'B&W Film',
  monochromeFilterHue: 'B&W Filter',
  monochromeFilterStrength: 'B&W Filter',
  monochromeMix: 'B&W Mix',
  monochromeToning: 'Toning',
  curves: 'Curves',
  crop: 'Crop',
  masks: 'Masks',
  rating: 'Rating',
};

const MAX_CHANGES = 6;
const UPSTREAM_CROP_RATIOS = [
  [1, 1],
  [4, 3],
  [3, 4],
  [3, 2],
  [2, 3],
  [5, 4],
  [4, 5],
  [16, 9],
  [9, 16],
  [2, 1],
];

const CLOCK_KEY_GROUPS: Record<string, string> = {
  aspectRatio: 'crop',
  pointCurves: 'curves',
  parametricCurve: 'curves',
};

const formatKey = (key: string) =>
  KEY_NAMES[key] ?? key.replace(/([A-Z])/g, ' $1').replace(/^./, (str) => str.toUpperCase());

const summarizeChanges = (changes: string[]) => {
  const unique = Array.from(new Set(changes));
  if (unique.length === 0) return 'Adjustment';
  const extra = unique.length - MAX_CHANGES;
  return unique.slice(0, MAX_CHANGES).join(', ') + (extra > 0 ? ` (+${extra} more)` : '');
};

const formatValue = (value: unknown) => {
  if (typeof value === 'number') return `${value > 0 ? '+' : ''}${Number(value.toFixed(2))}`;
  if (typeof value === 'boolean') return value ? 'On' : 'Off';
  return null;
};

const withValue = (name: string, value: unknown) => {
  const formatted = formatValue(value);
  return formatted === null ? name : `${name} ${formatted}`;
};

const definedKeys = (value: object) =>
  Array.isArray(value)
    ? Object.keys(value)
    : Object.keys(value).filter((key) => (value as Record<string, unknown>)[key] !== undefined);

/** A History step's identity, stable across saves of its `.rrhistory` (#306). */
export const withStepId = (details: HistoryDetails): HistoryDetails => ({ ...details, id: uuid() });

export const initialHistoryDetails = (): HistoryDetails =>
  withStepId({ actor: 'system', label: 'Initial state', changedKeys: [], timestamp: Date.now() });

export function sameAdjustmentValue(before: unknown, after: unknown): boolean {
  if (before === after) return true;
  if (!before || !after || typeof before !== 'object' || typeof after !== 'object') return false;
  if (Array.isArray(before) !== Array.isArray(after)) return false;
  const leftKeys = definedKeys(before);
  const rightKeys = definedKeys(after);
  return (
    leftKeys.length === rightKeys.length &&
    leftKeys.every((key) =>
      sameAdjustmentValue((before as Record<string, unknown>)[key], (after as Record<string, unknown>)[key]),
    )
  );
}

const title = (key: string) => key.replace(/([A-Z])/g, ' $1').replace(/^./, (letter) => letter.toUpperCase());
const number = (value: number) => `${value > 0 ? '+' : ''}${Number(value.toFixed(4))}`;
const transition = (before: unknown, after: number) =>
  `${typeof before === 'number' ? number(before) : '—'} → ${number(after)}`;
const channelName = (key: string) => title(key === 'luma' ? 'luma' : key.replace(/s$/, ''));

function numericDisplay(before: unknown, after: unknown, name: string): HistoryDetails['display'] {
  if (typeof before === 'number' && typeof after === 'number')
    return { name, delta: number(after - before), value: String(Number(after.toFixed(4))) };
  if (!after || typeof after !== 'object' || Array.isArray(after)) return undefined;
  const old = (before ?? {}) as Record<string, unknown>;
  const changes = Object.entries(after).filter(([key, value]) => !sameAdjustmentValue(old[key], value));
  if (changes.length !== 1) return undefined;
  const [key, value] = changes[0];
  return numericDisplay(old[key], value, `${name}: ${name === 'HSL' ? channelName(key) : title(key)}`);
}

function nestedChanges(before: unknown, after: unknown, prefix: string): string[] {
  if (!after || typeof after !== 'object' || Array.isArray(after)) return [prefix];
  const old = (before ?? {}) as Record<string, unknown>;
  return Object.entries(after).flatMap(([key, value]) => {
    if (sameAdjustmentValue(old[key], value)) return [];
    const path = `${prefix}${prefix ? ': ' : ''}${title(key)}`;
    return typeof value === 'number'
      ? [`${path} ${transition(old[key], value)}`]
      : typeof value === 'boolean'
        ? [`${path} ${value ? 'on' : 'off'}`]
        : value && typeof value === 'object' && !Array.isArray(value)
          ? nestedChanges(old[key], value, path)
          : [path];
  });
}

// What an AI mask stores about how it was computed or is drawn. Not settings, so not part of a step's name.
const AI_BOOKKEEPING = new Set(['aiSource', 'anchor', 'edgeFeather', 'strokes']);
const AI_GEOMETRY = new Set([
  'flipHorizontal',
  'flipVertical',
  'orientationSteps',
  'rotation',
  'startX',
  'startY',
  'endX',
  'endY',
]);

function maskChanges(before: Adjustments['masks'], after: Adjustments['masks']): string[] {
  const changes: string[] = [];
  for (const old of before ?? [])
    if (!after.some((mask) => mask.id === old.id)) changes.push(`Delete mask: ${old.name || old.id}`);
  for (const mask of after) {
    const old = before?.find((item) => item.id === mask.id);
    const name = mask.name || mask.id;
    if (!old) {
      changes.push(`Add mask: ${name}`);
      continue;
    }
    if (sameAdjustmentValue(old, mask)) continue;
    const look = (item: typeof mask) => item.adjustments && withoutMaskLight(item.adjustments);
    const local = nestedChanges(look(old), look(mask), name);
    const light = maskLightChange(old.adjustments, mask.adjustments);
    if (light) local.unshift(`${name}: ${light}`);
    if (!sameAdjustmentValue(old.subMasks, mask.subMasks)) {
      const modified = mask.subMasks.filter(
        (sub) =>
          !sameAdjustmentValue(
            old.subMasks.find((item) => item.id === sub.id),
            sub,
          ),
      );
      const fields = new Set<string>();
      for (const sub of modified) {
        const previous = old.subMasks.find((item) => item.id === sub.id);
        if (!previous) {
          fields.add(`add ${sub.type}`);
          continue;
        }
        const oldParameters = (previous.parameters ?? {}) as Record<string, unknown>;
        const parameters = (sub.parameters ?? {}) as Record<string, unknown>;
        const isAi = sub.type.startsWith('ai-');
        for (const key of Object.keys(parameters))
          if (
            !AI_BOOKKEEPING.has(key) &&
            !(isAi && AI_GEOMETRY.has(key)) &&
            !sameAdjustmentValue(oldParameters[key], parameters[key])
          )
            fields.add(
              key === 'maskDataBase64'
                ? 'AI selection'
                : typeof parameters[key] === 'number'
                  ? `${title(key)} ${transition(oldParameters[key], parameters[key])}`
                  : typeof parameters[key] === 'boolean'
                    ? `${title(key)} ${parameters[key] ? 'on' : 'off'}`
                    : title(key),
            );
        for (const key of ['visible', 'invert', 'opacity', 'mode'] as const)
          if (previous[key] !== sub[key])
            fields.add(
              typeof sub[key] === 'number'
                ? `${title(key)} ${transition(previous[key], sub[key])}`
                : typeof sub[key] === 'boolean'
                  ? `${title(key)} ${sub[key] ? 'on' : 'off'}`
                  : title(key),
            );
      }
      if (mask.subMasks.length < old.subMasks.length) fields.add('remove component');
      local.push(`${name}: ${[...fields].join(', ') || 'mask area'}`);
    }
    for (const key of ['opacity', 'visible', 'invert', 'name'] as const)
      if (mask[key] !== old[key]) {
        const value = mask[key];
        local.push(
          `${name}: ${title(key)} ${typeof value === 'number' ? transition(old[key], value) : typeof value === 'boolean' ? (value ? 'on' : 'off') : String(value)}`,
        );
      }
    changes.push(...local);
  }
  return changes;
}

function cropLabel(after: Adjustments): string {
  if (!after.crop) return 'Crop cleared';
  const ratio = after.aspectRatio || after.crop.width / after.crop.height;
  const standard = [
    [1, 1],
    [3, 4],
    [4, 3],
    [2, 3],
    [3, 2],
    [4, 5],
    [5, 4],
    [9, 16],
    [16, 9],
    [2, 1],
  ].find(([w, h]) => Math.abs(ratio - w / h) < 0.0001);
  return `Crop ${standard ? standard.join(':') : `${Math.round(after.crop.width)} × ${Math.round(after.crop.height)}`}`;
}

export function describeHistoryChange(
  before: Adjustments,
  after: Adjustments,
  actor: HistoryDetails['actor'],
): HistoryDetails {
  const changedKeys = Object.keys(after).filter((key) => !sameAdjustmentValue(before[key], after[key]));
  const changes = changedKeys.flatMap((key): string[] => {
    if (key === 'activeTools' || key === 'sectionVisibility') return [];
    if (key === 'masks') return maskChanges(before.masks, after.masks);
    if (key === 'crop' || key === 'aspectRatio')
      return key === 'aspectRatio' && changedKeys.includes('crop') ? [] : [cropLabel(after)];
    if (['curves', 'pointCurves', 'parametricCurve'].includes(key)) {
      if (key === 'curves' && (changedKeys.includes('pointCurves') || changedKeys.includes('parametricCurve')))
        return [];
      if (!after[key] || typeof after[key] !== 'object') return ['Tone curve'];
      const previous = before[key] as Record<string, unknown> | undefined;
      return Object.entries(after[key] as Record<string, unknown>)
        .filter(([channel, value]) => !sameAdjustmentValue(previous?.[channel], value))
        .map(([channel]) => `Tone curve (${title(channel)})`);
    }
    if (key === 'hsl') {
      return Object.entries(after.hsl).flatMap(([channel, value]) =>
        nestedChanges(before.hsl[channel], value, `HSL: ${channelName(channel)}`),
      );
    }
    if (key === 'colorGrading' || key === 'colorCalibration') return nestedChanges(before[key], after[key], title(key));
    const value = after[key];
    if (typeof value === 'number') return [`${title(key)} ${transition(before[key], value)}`];
    if (typeof value === 'boolean') return [`${title(key)} ${value ? 'on' : 'off'}`];
    return [key === 'aiPatches' ? formatKey(key) : title(key)];
  });
  const distinct = [...new Set(changes)];
  const numericKey = changedKeys.length === 1 ? changedKeys[0] : undefined;
  const display =
    numericKey &&
    (typeof after[numericKey] === 'number' || ['hsl', 'colorGrading', 'colorCalibration'].includes(numericKey))
      ? numericDisplay(before[numericKey], after[numericKey], numericKey === 'hsl' ? 'HSL' : title(numericKey))
      : undefined;
  return {
    actor,
    ...(display ? { display } : {}),
    label: `${actor === 'assistant' ? 'AI: ' : ''}${distinct.slice(0, 6).join(', ') || 'Adjustment'}${distinct.length > 6 ? ` (+${distinct.length - 6} more)` : ''}`,
    changedKeys,
    timestamp: Date.now(),
  };
}

export function historyMenuPlacement(
  anchor: { left: number; right: number; top: number; bottom: number },
  viewportWidth: number,
  viewportHeight: number,
) {
  const width = Math.max(1, Math.min(384, viewportWidth * 0.9, viewportWidth - 16));
  const maxHeight = Math.max(1, Math.min(320, viewportHeight - 16));
  const left = Math.max(8, Math.min(anchor.right - width, viewportWidth - width - 8));
  const below = viewportHeight - anchor.bottom - 12;
  const top = below >= Math.min(160, maxHeight) ? anchor.bottom + 12 : Math.max(8, anchor.top - maxHeight - 12);
  return { left, top, width, maxHeight: Math.min(maxHeight, Math.max(1, viewportHeight - top - 8)) };
}

export function describeHistoryKeys(keys: string[]): string {
  const names = keys.map((key) => (key.startsWith('m.') ? 'masks' : key.replace(/^a\./, '')));
  const shown = names.length > 1 ? names.filter((name) => name !== 'activeTools') : names;
  return summarizeChanges(shown.map((name) => formatKey(CLOCK_KEY_GROUPS[name] ?? name)));
}

export const formatHistoryTime = (time: number, language: string) => {
  const date = new Date(time);
  const now = new Date();
  const options: Intl.DateTimeFormatOptions =
    date.toDateString() === now.toDateString()
      ? { hour: '2-digit', minute: '2-digit' }
      : date.getFullYear() === now.getFullYear()
        ? { month: 'short', day: 'numeric' }
        : { year: 'numeric', month: 'short', day: 'numeric' };
  return date.toLocaleString(language, options);
};
