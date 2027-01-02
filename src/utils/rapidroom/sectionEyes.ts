import {
  ADJUSTMENT_SECTIONS,
  CURVE_ADJUSTMENT_KEYS,
  getActiveTools,
  type ActiveTools,
  type Adjustments,
} from '../adjustments';

// #1340: the eye on a tool (`activeTools`) hides its values without changing them. Whatever takes values to
// another photo takes the eyes that hide them along, and only those.

type Eyes = Parameters<typeof getActiveTools>[0];

const allKeys = Object.values(ADJUSTMENT_SECTIONS).flat();
const group = (prefix: string) => allKeys.filter((key) => key.startsWith(prefix));

/** The values that each eye hides in the renderer. The tone mapper and the camera's look have no eye. */
const HIDDEN_BY: Record<string, string[]> = {
  basic: ['exposure', 'brightness', 'contrast', 'highlights', 'shadows', 'whites', 'blacks'],
  curves: CURVE_ADJUSTMENT_KEYS,
  whiteBalance: ['whiteBalance', 'temperature', 'tint'],
  colorPresence: [
    'saturation',
    'vibrance',
    'strongColors',
    'monochromeEnabled',
    'monochromeFilm',
    'monochromeFilterHue',
    'monochromeFilterStrength',
  ],
  hue: ['hue'],
  colorGrading: ['colorGrading', 'monochromeToning'],
  colorMixer: ['hsl', 'pointColor', 'monochromeMix'],
  colorCalibration: ['colorCalibration'],
  sharpening: group('sharpness'),
  presence: ['clarity', 'dehaze', 'structure', ...group('centré')],
  noiseReduction: ['lumaNoiseReduction', 'colorNoiseReduction', ...group('aiDenoise')],
  superResolution: group('aiUpscale'),
  shakeReduction: group('shakeReduction'),
  chromaticAberration: [...group('chromaticAberration'), ...group('defringe')],
  negativeConversion: group('negative'),
  creative: ['glowAmount', 'halationAmount', 'flareAmount'],
  lensBlur: group('lensBlur'),
  relight: group('relight'),
  fog: group('fog'),
  lut: [...group('lut'), 'lutData'],
  vignette: group('vignette'),
  motionBlur: group('motionBlur'),
  pixelate: group('pixelate'),
  grain: group('grain'),
};

const EYE_OF: Record<string, string> = Object.fromEntries(
  Object.entries(HIDDEN_BY).flatMap(([tool, keys]) => keys.map((key) => [key, tool])),
);

/** The eyes of the values in `patch`, as they are in `source`. One that it says nothing about is on. */
export const eyesOf = (patch: object, source: Eyes = patch): ActiveTools => {
  const tools = getActiveTools(source);
  return Object.fromEntries(
    Object.keys(patch).flatMap((key) => (EYE_OF[key] ? [[EYE_OF[key], tools[EYE_OF[key]] !== false]] : [])),
  );
};

/** The eyes that switched between `from` and `to`, among the tools whose keys are in `includedKeys`. */
export const changedEyes = (from: Eyes, to: Eyes, includedKeys: readonly string[]): ActiveTools => {
  const [before, after] = [getActiveTools(from), getActiveTools(to)];
  const allowed = new Set(includedKeys.flatMap((key) => (EYE_OF[key] ? [EYE_OF[key]] : [])));
  return Object.fromEntries(
    [...allowed].flatMap((tool) => {
      const was = before[tool] !== false;
      const is = after[tool] !== false;
      return was === is ? [] : [[tool, is]];
    }),
  );
};

/** `patch` with exactly the eyes of its values. Without a `source`, values that came without eyes show. */
export const withEyes = <T extends Partial<Adjustments>>(patch: T, source: Eyes = patch): T => {
  const eyes = eyesOf(patch, source);
  const { activeTools: _, ...values } = patch;
  return { ...values, ...(Object.keys(eyes).length > 0 && { activeTools: eyes }) } as T;
};

/** The same as `merge_eyes` in sidecars/rapidroom.rs. What already is as wanted is not written. */
export const mergeEyes = (base: Eyes, eyes: ActiveTools | null | undefined): ActiveTools => {
  const tools = getActiveTools(base);
  const changed = Object.entries(eyes ?? {}).filter(([tool, isOn]) => (tools[tool] !== false) !== isOn);
  return changed.length ? { ...tools, ...Object.fromEntries(changed) } : tools;
};

/** `base` after a paste of `patch`: each value is replaced, but the eyes of other tools stay. */
export const pastePatchOnto = <T extends Eyes>(base: T, patch: Partial<Adjustments>): T => {
  const { activeTools, ...values } = patch;
  return { ...base, ...values, ...(activeTools && { activeTools: mergeEyes(base, activeTools) }) };
};
