// Builds the adjustment and mask reference that ships with the RapidRoom skill
// (rapidroom/plugin/skills/rapidroom/references/adjustments.md). Keys and defaults come from
// INITIAL_ADJUSTMENTS, slider ranges from the slider props in the editor's components, mask
// types and defaults from createSubMask. Only the notes are written by hand.
// adjustmentReference.test.ts fails when the committed file differs from what this builds.
import {
  ADJUSTMENT_GROUPS,
  createRelightLight,
  INITIAL_ADJUSTMENTS,
  INITIAL_MASK_ADJUSTMENTS,
  INITIAL_MASK_CONTAINER,
} from './adjustments';
import { ADJUSTMENT_NOTES, MASK_TYPE_NOTES } from './adjustmentReferenceNotes';
import { createSubMask } from './maskUtils';
import { Mask, SubMaskMode } from '../types/masks';
import type { Curves, ParametricCurve } from './adjustments';
import type { ImageDimensions } from '../hooks/useImageRenderSize';
import { RELATIVE_RANGE } from './whiteBalance';
import { RAW_WHITE_BALANCE_PRESETS } from './rapidroom/whiteBalancePresets';
import { MAX_FINE_ROTATION } from './cropUtils';

interface MaskPanelConfig {
  parameters?: Array<{
    key: string;
    min: number;
    max: number;
    step: number;
    defaultValue: number;
    multiplier?: number;
  }>;
}

const HSL_BANDS = Object.keys(INITIAL_ADJUSTMENTS.hsl);
const CURVE_CHANNELS = Object.keys(INITIAL_ADJUSTMENTS.curves);
const CALIBRATION_PRIMARIES = ['red', 'green', 'blue'];

interface SliderRange {
  min: number;
  max: number;
  step: number;
  maskMin?: number;
}

// A slider's `value` prop, mapped to the adjustment path it shows. `<band>`, `<channel>`,
// `<primary>` and `<tone>` stand for each HSL band, curve channel, calibration primary and toning tone.
const VALUE_PATHS: Array<[RegExp, (m: RegExpMatchArray) => string]> = [
  [/^adjustments\.([\wé]+)$/, (m) => m[1]],
  [/^activeLight\.(\w+)$/, (m) => `relightLights.<light>.${m[1]}`],
  [/^displayedWhiteBalance\.(temperature|tint)$/, (m) => m[1]],
  [/^colorGrading\.(\w+)$/, (m) => `colorGrading.${m[1]}`],
  [/^colorCalibration\.(\w+)$/, (m) => `colorCalibration.${m[1]}`],
  [/^currentHsl\.(\w+)$/, (m) => `hsl.<band>.${m[1]}`],
  [/^hsl\[color\]\[property\]$/, () => 'hsl.<band>.<property>'],
  [/^currentValues\.(hue|saturation)$/, (m) => `colorCalibration.<primary>${m[1] === 'hue' ? 'Hue' : 'Saturation'}`],
  [/^activeParametricSettings\.(\w+)$/, (m) => `parametricCurve.<channel>.${m[1]}`],
  [/^exposureValue$/, () => 'exposure'],
  [/^displayRotation$/, () => 'rotation'],
  // Optional inside `guidedPerspective`; described with its lines.
  [/^adjustments\.guidedPerspective\?\.strength$/, () => 'guidedPerspective.strength'],
  [/^lutIntensity$/, () => 'lutIntensity'],
  [/^filterHue$/, () => 'monochromeFilterHue'],
  [/^filterStrength$/, () => 'monochromeFilterStrength'],
  [/^values\[name\]$/, () => 'monochromeMix.<band>'],
  [/^toning\[hueKey\]$/, () => 'monochromeToning.<tone>Hue'],
  [/^toning\[saturationKey\]$/, () => 'monochromeToning.<tone>Saturation'],
  [/^toning\.balance$/, () => 'monochromeToning.balance'],
];

const readBalanced = (source: string, start: number): number => {
  let depth = 0;
  let quote: string | null = null;
  for (let i = start; i < source.length; i++) {
    const c = source[i];
    if (quote) {
      if (c === '\\') i++;
      else if (c === quote) quote = null;
    } else if (c === '"' || c === "'" || c === '`') quote = c;
    else if (c === '{') depth++;
    else if (c === '}' && --depth === 0) return i + 1;
  }
  throw new Error(`Unbalanced braces at ${start}`);
};

// The props of every <Slider .../> element, as raw expression text.
export const parseSliderProps = (source: string): Array<Record<string, string>> => {
  const sliders: Array<Record<string, string>> = [];
  const tag = /<Slider\s/g;
  let match;
  while ((match = tag.exec(source))) {
    const props: Record<string, string> = {};
    let i = match.index + match[0].length;
    while (i < source.length) {
      while (/\s/.test(source[i])) i++;
      if (source.startsWith('/>', i)) break;
      if (source[i] === '{') {
        i = readBalanced(source, i);
        continue;
      }
      const name = /^[\w-]+/.exec(source.slice(i));
      if (!name) throw new Error(`Unexpected "${source.slice(i, i + 20)}" in <Slider>`);
      i += name[0].length;
      if (source[i] !== '=') {
        props[name[0]] = 'true';
        continue;
      }
      i++;
      if (source[i] === '{') {
        const end = readBalanced(source, i);
        props[name[0]] = source.slice(i + 1, end - 1).trim();
        i = end;
      } else {
        const end = source.indexOf(source[i], i + 1);
        props[name[0]] = source.slice(i + 1, end);
        i = end + 1;
      }
    }
    sliders.push(props);
  }
  return sliders;
};

const parseBound = (expression: string): { value: number; maskValue?: number } => {
  const forMask = /^isForMask\s*\?\s*(-?[\d.]+)\s*:\s*(-?[\d.]+)$/.exec(expression);
  if (forMask) return { value: Number(forMask[2]), maskValue: Number(forMask[1]) };
  // These sliders display both modes; relative scalar keys keep their relative range.
  const relative = /^kelvinAsShot\s*\?[^:]+:\s*(.+)$/.exec(expression)?.[1] ?? expression;
  const constants: Record<string, number> = {
    tintRange: RELATIVE_RANGE,
    RELATIVE_RANGE,
    MAX_FINE_ROTATION,
  };
  const negated = relative.startsWith('-') && relative.slice(1) in constants;
  const value =
    relative in constants ? constants[relative] : negated ? -constants[relative.slice(1)] : Number(relative);
  if (Number.isNaN(value)) throw new Error(`Can't read slider bound "${expression}"`);
  return { value };
};

export const sliderPath = (valueExpression: string): string | null => {
  const bare = valueExpression
    .replace(/^[\w.]+\s*\?\s*0\s*:\s*/, '')
    .replace(/^\((.*)\)$/, '$1')
    .replace(/\s*(\|\||\?\?)\s*[-\d.]+$/, '')
    .replace(/^\((.*)\)$/, '$1')
    .trim();
  for (const [pattern, toPath] of VALUE_PATHS) {
    const m = bare.match(pattern);
    if (m) return toPath(m);
  }
  return null;
};

// Slider ranges by adjustment path. Sliders whose value can't be mapped are returned in
// `unmapped`, so a new slider can't go unnoticed.
export const collectSliderRanges = (sources: Record<string, string>) => {
  const ranges: Record<string, SliderRange> = {};
  const unmapped: string[] = [];
  for (const [file, source] of Object.entries(sources)) {
    for (const props of parseSliderProps(source)) {
      const path = props.value ? sliderPath(props.value) : null;
      if (!path) {
        unmapped.push(`${file}: value={${props.value}}`);
        continue;
      }
      const min = parseBound(props.min);
      const range: SliderRange = {
        min: min.value,
        max: parseBound(props.max).value,
        step: parseBound(props.step ?? '1').value,
      };
      if (min.maskValue !== undefined) range.maskMin = min.maskValue;
      const paths =
        path === 'hsl.<band>.<property>'
          ? ['hue', 'saturation', 'luminance'].map((property) => `hsl.<band>.${property}`)
          : path === 'monochromeMix.<band>'
            ? Object.keys(INITIAL_ADJUSTMENTS.monochromeMix).map((band) => `monochromeMix.${band}`)
            : path.includes('<tone>')
              ? ['highlight', 'shadow'].map((tone) => path.replace('<tone>', tone))
              : [path];
      for (const key of paths) {
        const existing = ranges[key];
        if (existing && JSON.stringify(existing) !== JSON.stringify(range)) {
          throw new Error(`Two sliders for ${key} disagree: ${JSON.stringify(existing)} vs ${JSON.stringify(range)}`);
        }
        ranges[key] = range;
      }
    }
  }
  return { ranges, unmapped };
};

// The GUI parameters of each mask type, from SUB_MASK_CONFIG in MasksPanel.tsx.
const parseMaskConfig = (source: string): Record<string, MaskPanelConfig> => {
  const start = source.indexOf('const SUB_MASK_CONFIG');
  if (start < 0) throw new Error('SUB_MASK_CONFIG not found in MasksPanel.tsx');
  const open = source.indexOf('{', source.indexOf('=', start));
  const literal = source
    .slice(open, readBalanced(source, open))
    .replace(/\[Mask\.(\w+)\]/g, (_, member) => JSON.stringify(Mask[member as keyof typeof Mask]));
  return new Function(`return (${literal});`)();
};

interface Row {
  path: string;
  type: string;
  defaultValue: unknown;
  range?: SliderRange;
  inMasks: boolean;
}

const typeOf = (value: unknown, path: string): string => {
  if (path === 'aspectRatio') return 'number | null';
  if (value === null) {
    if (/^(lutPath|lutName|lutData|lensMaker|lensModel|lensBlurDepthMap|relightNormalMap|fogDepthMap)$/.test(path))
      return 'string | null';
    return 'object | null';
  }
  if (Array.isArray(value)) return 'array';
  return typeof value;
};

const rowsFor = (path: string, value: unknown, inMasks: boolean): Row[] => {
  const row = (p: string, v: unknown): Row => ({ path: p, type: typeOf(v, p), defaultValue: v, inMasks });
  if (path === 'activeTools') return [row(path, value)];
  if (path === 'relightLights') {
    const light = { ...createRelightLight(0.5, 0.5), id: '<uuid>' };
    return [row(path, value), ...Object.entries(light).map(([key, item]) => row(`relightLights.<light>.${key}`, item))];
  }
  if (path === 'hsl') {
    return ['hue', 'saturation', 'luminance'].map((k) => row(`hsl.<band>.${k}`, 0));
  }
  if (path === 'parametricCurve') {
    return Object.entries((value as ParametricCurve).luma).map(([k, v]) => row(`parametricCurve.<channel>.${k}`, v));
  }
  if (path === 'curves' || path === 'pointCurves') {
    return [row(`${path}.<channel>`, (value as Curves).luma)];
  }
  if (path === 'colorCalibration') {
    const rows = [row('colorCalibration.shadowsTint', 0)];
    return rows.concat(['Hue', 'Saturation'].map((k) => row(`colorCalibration.<primary>${k}`, 0)));
  }
  if (path === 'colorGrading') {
    return Object.entries(value as object).flatMap(([k, v]) =>
      typeof v === 'number'
        ? [row(`colorGrading.${k}`, v)]
        : Object.entries(v).map(([c, d]) => row(`colorGrading.${k}.${c}`, d)),
    );
  }
  if (value && typeof value === 'object' && !Array.isArray(value) && path !== 'crop') {
    return Object.entries(value).map(([k, v]) => row(`${path}.${k}`, v));
  }
  return [row(path, value)];
};

const referenceRows = (ranges: Record<string, SliderRange>): Row[] =>
  Object.entries(INITIAL_ADJUSTMENTS).flatMap(([key, value]) =>
    rowsFor(key, value, key in INITIAL_MASK_ADJUSTMENTS).map((row) => ({ ...row, range: ranges[row.path] })),
  );

const formatNumber = (n: number) => String(Number(n.toFixed(4)));

const formatDefault = (value: unknown): string => {
  if (typeof value === 'number') return formatNumber(value);
  const json = JSON.stringify(value);
  return json.length > 40 ? `${json.slice(0, 37)}…` : json;
};

const formatRange = (row: Row): string => {
  if (!row.range) return '';
  const { min, max, maskMin } = row.range;
  const text = `${formatNumber(min)} to ${formatNumber(max)}`;
  return maskMin === undefined ? text : `${text} (masks: ${formatNumber(maskMin)} to ${formatNumber(max)})`;
};

const cell = (text: string) => text.replace(/\|/g, '\\|').replace(/\n/g, ' ');

type Messages = { [key: string]: string | Messages };

const lookup = (messages: Messages, key: string): string => {
  const found = key
    .split('.')
    .reduce<string | Messages | undefined>(
      (node, part) => (typeof node === 'object' ? node[part] : undefined),
      messages,
    );
  return typeof found === 'string' ? found : key;
};

const table = (rows: Row[]): string[] => [
  '| Key | Type | Default | Slider range | Step | Masks | Notes |',
  '| --- | --- | --- | --- | --- | --- | --- |',
  ...rows.map((row) =>
    [
      '',
      `\`${row.path}\``,
      cell(row.type),
      `\`${cell(formatDefault(row.defaultValue))}\``,
      formatRange(row),
      row.range ? formatNumber(row.range.step) : '',
      row.inMasks ? 'yes' : '',
      cell(ADJUSTMENT_NOTES[row.path] ?? ''),
      '',
    ]
      .join(' | ')
      .trim(),
  ),
];

const whiteBalancePresetReference = (): string[] => [
  '',
  'The raw-photo GUI presets write the following absolute `whiteBalance` values and set both relative offsets to zero. As Shot instead writes `whiteBalance: null` and zero offsets. Non-raw photos expose only As Shot and Custom, and Auto is currently unavailable.',
  '',
  '| GUI preset | `whiteBalance.temperature` | `whiteBalance.tint` |',
  '| --- | ---: | ---: |',
  ...Object.entries(RAW_WHITE_BALANCE_PRESETS).map(
    ([id, values]) => `| ${id[0].toUpperCase()}${id.slice(1)} | ${values.temperature} | ${values.tint} |`,
  ),
  '',
];

const maskSection = (maskConfig: Record<string, MaskPanelConfig>): string[] => {
  const lines = [
    '## Masks',
    '',
    'Masks live in the `masks` array. Each entry is a mask container with its own adjustments (the keys marked **Masks** above). They are added to the global values where the mask applies, so a mask `exposure` of −0.5 darkens that area by about 0.6 EV on top of the global edit.',
    '',
    '- Sub-masks are combined in order: each is inverted if set and scaled by its opacity, then `additive` takes the maximum, `subtractive` subtracts and `intersect` takes the minimum. The container’s `invert` and `opacity` apply last.',
    '- Positions and sizes are in full-resolution pixels of the image after rotation and flips, before the crop.',
    '- `generate_ai_mask` runs the existing local subject/foreground/sky models, preserving sibling components and committing one labelled history step only if the edit remains unchanged. Subject point/box defaults to `coordinateSpace: "view"`; fractions describe the cropped, lens-corrected view. First use may download the same verified weights as the GUI.',
    '- `render_mask` returns the actual grayscale composite matte without changing history. `convert_coordinates` maps view fractions to mask pixels before crop on the same corrected/oriented canvas (not uncorrected sensor pixels). Use its returned revision for placement. `upsert_masks` validates every entry before one atomic history step; `sample_region` can measure a labelled `regions` array from one shared render.',
    '- Discovery validates each container/component and local adjustment. `upsert_mask` creates or deep-updates one id while preserving siblings; `remove_mask` removes only that id. A supplied `subMasks` replaces only its container’s component array. Full `masks` arrays in set/update replace every container. Read the latest revision before each mutation.',
    '- IDs contain 1–128 ASCII letters, digits, underscore, colon, dot or hyphen. Sparse local settings receive defaults, including nested HSL/grading channels. Parametric `split1 < split2 < split3` is checked after existing-value merge or defaults 25/50/75. Echoed display names retain stored names; intentional new names use the existing bounded text policy.',
    '- Radial/brush feather is 0–1; colour/luminance/AI feather is 0–100. Set `edgeFeather: true` with a new feather on AI masks (not depth) to keep the outline. A background mask is `ai-foreground` with `invert: true`. Coordinates are full-resolution image pixels before crop, independent of display/preview size. `crop` is `{x,y,width,height,unit:"px"|"%"}`, or null; set `aspectRatio` separately to `0` for Original, `null` for Free, or a positive fixed width ÷ height. Use `convert_coordinates` for view fractions or `generate_ai_mask` to run a model. Editing existing bitmap parameters with upsert_mask does not run inference.',
    '',
    'A new container looks like this (`id` can be a UUID):',
    '',
    '```json',
    JSON.stringify({ ...INITIAL_MASK_CONTAINER, id: 'local-mask', adjustments: { exposure: 0.5 } }, null, 2),
    '```',
    '',
    `Sub-mask fields: \`id\`, \`type\`, \`mode\` (${Object.values(SubMaskMode)
      .map((m) => `\`${m}\``)
      .join(', ')}), \`invert\`, \`opacity\` (0 to 100), \`visible\`, \`parameters\`.`,
    '',
    'Default parameters below are for a 6000 × 4000 image; positions and radii are in image pixels.',
    '',
    '| Type | Default parameters | Sliders in the mask panel | Notes |',
    '| --- | --- | --- | --- |',
  ];
  for (const type of Object.values(Mask)) {
    const { parameters } = createSubMask(type, { width: 6000, height: 4000 } as ImageDimensions);
    const sliders = (maskConfig[type]?.parameters ?? [])
      .map(
        (p) =>
          `\`${p.key}\` ${p.min} to ${p.max}${p.multiplier ? ` (stored ÷ ${p.multiplier})` : ''}, default ${p.defaultValue}`,
      )
      .join('; ');
    lines.push(
      `| \`${type}\` | \`${cell(JSON.stringify(parameters ?? {}))}\` | ${cell(sliders)} | ${cell(MASK_TYPE_NOTES[type] ?? '')} |`,
    );
  }
  return lines;
};

export const buildAdjustmentReference = (inputs: {
  sliderSources: Record<string, string>;
  maskPanelSource: string;
  enMessages: Messages;
}): { markdown: string; unmapped: string[]; rows: Row[] } => {
  const { ranges, unmapped } = collectSliderRanges(inputs.sliderSources);
  const rows = referenceRows(ranges);
  const byKey = new Map<string, Row[]>();
  for (const row of rows) {
    const key = row.path.split('.')[0];
    byKey.set(key, [...(byKey.get(key) ?? []), row]);
  }

  const lines = [
    '<!-- Generated by src/utils/adjustmentReference.ts from the RapidRoom source. Do not edit by hand: change the code or the notes in src/utils/adjustmentReferenceNotes.ts, then run `npx vitest run src/utils/adjustmentReference.test.ts -u`. -->',
    '',
    '# Adjustment and mask reference',
    '',
    'Every key of an edit, as `get_image_state` returns it and `update_adjustments` takes it. Keys, defaults and slider ranges are generated from the RapidRoom source (`INITIAL_ADJUSTMENTS` in `src/utils/adjustments.ts` and the editor sliders), so they match this version of RapidRoom.',
    '',
    '- **Slider range** is what the editor slider shows. The MCP server validates against its own schema (`tools/list`), which is sometimes wider; stay inside the slider range so the user can see and adjust your value. Blank means there is no slider for it.',
    `- \`<band>\` is one of ${HSL_BANDS.map((b) => `\`${b}\``).join(', ')}. \`<channel>\` is one of ${CURVE_CHANNELS.map((c) => `\`${c}\``).join(', ')}. \`<primary>\` is one of ${CALIBRATION_PRIMARIES.map((p) => `\`${p}\``).join(', ')} (for example \`colorCalibration.redHue\`).`,
    '- `relightLights.<light>` describes one item in the `relightLights` array; its defaults apply to a newly placed light, while the array itself defaults to empty. Preserve other lights when replacing the array.',
    '- **Relight and Fog need a generated map.** `generate_relight_normal_map` and `generate_fog_depth_map` run the same local models as the editor and store the map for the open photo, as one undoable step. Call the tool first, then set `relightLights` or the fog controls; the effect does nothing without its map. They reuse the photo’s existing map, accept `enable: true` to switch the effect on in the same step, and return a small preview. First use may download the same verified weights as the GUI; no cloud inference. Never write `relightNormalMap` or `fogDepthMap` yourself: a map is only valid for the photo it was made for.',
    '- **Masks: yes** means a mask container has the key too, under `masks[i].adjustments`.',
    '- `update_adjustments` merges nested objects, so `{"hsl": {"blues": {"saturation": -20}}}` changes one value.',
    '',
  ];

  const seen = new Set<string>();
  for (const [section, groups] of Object.entries(ADJUSTMENT_GROUPS)) {
    if (section === 'masks') continue;
    lines.push(`## ${section[0].toUpperCase()}${section.slice(1)}`, '');
    for (const group of groups) {
      const groupRows = group.keys.flatMap((key) => {
        seen.add(key);
        return byKey.get(key) ?? [];
      });
      lines.push(
        `### ${lookup(inputs.enMessages, group.label)}`,
        '',
        ...table(groupRows),
        ...(group.keys.includes('whiteBalance') ? whiteBalancePresetReference() : []),
        '',
      );
    }
  }
  const rest = [...byKey.keys()].filter((key) => !seen.has(key));
  lines.push(
    '## Other keys',
    '',
    'Not part of Copy & Paste; most are set by the editor itself.',
    '',
    ...table(rest.flatMap((key) => byKey.get(key) ?? [])),
    '',
  );
  lines.push(...maskSection(parseMaskConfig(inputs.maskPanelSource)), '');

  return { markdown: lines.join('\n'), unmapped, rows };
};
