import type { ClassicVariant } from './classicPreset';

/**
 * Design tokens for the Classic look. "Classic dark" is the same design: it only
 * overrides the grey values listed in CLASSIC_DARK_GREYS (and CLASSIC_DARK_TEXT, one text colour). Every text colour has to
 * stay at or above 4.5:1 against the surface it sits on, in both variants
 * (classicTokens.test.ts computes the ratios).
 */
export interface ClassicTokens {
  chrome: string;
  canvas: string;
  panel: string;
  sectionBody: string;
  sectionEdge: string;
  scope: string;
  control: string;
  controlBorder: string;
  controlText: string;
  controlHover: string;
  controlHoverText: string;
  selection: string;
  selectionText: string;
  grid: string;
  cell: string;
  cellText: string;
  textActive: string;
  textLabel: string;
  textValue: string;
  textSubhead: string;
  textTitle: string;
  sliderTrack: string;
  sliderTrackEdge: string;
  sliderHandle: string;
  sliderHandleRim: string;
}

export const CLASSIC_TOKENS: ClassicTokens = {
  chrome: '#000000',
  canvas: '#222222',
  panel: '#292929',
  sectionBody: '#474747',
  sectionEdge: '#1f1f1f',
  scope: '#383838',
  control: '#575757',
  controlBorder: '#3a3a3a',
  controlText: '#d0d0d0',
  controlHover: '#707070',
  controlHoverText: '#ffffff',
  selection: '#b2b2b2',
  selectionText: '#202020',
  grid: '#666666',
  cell: '#878787',
  cellText: '#202020',
  textActive: '#ffffff',
  textLabel: '#c0c0c0',
  textValue: '#b8b8b8',
  textSubhead: '#b5b5b5',
  textTitle: '#a5a5a5',
  sliderTrack: '#6e6e6e',
  sliderTrackEdge: '#2a2a2a',
  sliderHandle: '#9a9a9a',
  sliderHandleRim: '#1a1a1a',
};

/** The only values "Classic dark" changes: darker greys, nothing else. */
export const CLASSIC_DARK_GREYS: Partial<ClassicTokens> = {
  canvas: '#161616',
  panel: '#1c1c1c',
  sectionBody: '#303030',
  sectionEdge: '#101010',
  scope: '#242424',
  control: '#404040',
  controlBorder: '#262626',
  controlHover: '#5d5d5d',
  selection: '#8c8c8c',
  grid: '#2b2b2b',
  cell: '#424242',
  sliderTrack: '#555555',
  sliderTrackEdge: '#1a1a1a',
  sliderHandleRim: '#0d0d0d',
};

/**
 * The one text colour Classic dark changes. The index number on a grid or filmstrip cell
 * has to flip to a light grey, because dark text cannot reach 4.5:1 on the darker cell.
 */
export const CLASSIC_DARK_TEXT: Partial<ClassicTokens> = {
  cellText: '#c0c0c0',
};

export const CLASSIC_METRICS = {
  radiusSection: '0px',
  radiusControl: '2px',
  sliderRow: '21px',
  sectionHeader: '26px',
  fontLabel: '11px',
  fontTitle: '14px',
} as const;

export function classicTokens(variant: ClassicVariant): ClassicTokens {
  return variant === 'classic-dark'
    ? { ...CLASSIC_TOKENS, ...CLASSIC_DARK_GREYS, ...CLASSIC_DARK_TEXT }
    : CLASSIC_TOKENS;
}

/** The pointed slider handle, tip up, drawn with its rim so one image carries both colours. */
export function classicHandleImage(tokens: Pick<ClassicTokens, 'sliderHandle' | 'sliderHandleRim'>): string {
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 11 15">` +
    `<polygon points="5.5,0.7 10.3,5.6 10.3,14.3 0.7,14.3 0.7,5.6" fill="${tokens.sliderHandle}" ` +
    `stroke="${tokens.sliderHandleRim}" stroke-width="1.2" stroke-linejoin="miter"/></svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
}

/** CSS custom properties for one variant, applied to the document root while Classic is on. */
export function classicCssVariables(variant: ClassicVariant): Record<string, string> {
  const t = classicTokens(variant);
  const m = CLASSIC_METRICS;
  return {
    '--classic-chrome': t.chrome,
    '--classic-canvas': t.canvas,
    '--classic-panel': t.panel,
    '--classic-section-body': t.sectionBody,
    '--classic-section-edge': t.sectionEdge,
    '--classic-scope': t.scope,
    '--classic-control': t.control,
    '--classic-control-border': t.controlBorder,
    '--classic-control-text': t.controlText,
    '--classic-control-hover': t.controlHover,
    '--classic-control-hover-text': t.controlHoverText,
    '--classic-selection': t.selection,
    '--classic-selection-text': t.selectionText,
    '--classic-grid': t.grid,
    '--classic-cell': t.cell,
    '--classic-cell-text': t.cellText,
    '--classic-text-active': t.textActive,
    '--classic-text-label': t.textLabel,
    '--classic-text-value': t.textValue,
    '--classic-text-subhead': t.textSubhead,
    '--classic-text-title': t.textTitle,
    '--classic-slider-track': t.sliderTrack,
    '--classic-slider-track-edge': t.sliderTrackEdge,
    '--classic-slider-handle': t.sliderHandle,
    '--classic-slider-handle-rim': t.sliderHandleRim,
    '--classic-slider-handle-image': classicHandleImage(t),
    '--classic-radius-section': m.radiusSection,
    '--classic-radius-control': m.radiusControl,
    '--classic-slider-row': m.sliderRow,
    '--classic-section-header': m.sectionHeader,
    '--classic-font-label': m.fontLabel,
    '--classic-font-title': m.fontTitle,
  };
}

/**
 * The colour theme's variables, pinned to Classic greys on <body> while Classic is on, so
 * the panels, canvas surround and every nested panel look the same under any colour theme.
 * `--color-*` mirrors `--app-*` because Tailwind resolves it once at the root, so a body-level
 * `--app-*` alone would not reach the utilities. Text colours are the Classic label and
 * subhead greys; classicTokens.test.ts checks them against every pinned surface.
 */
export function classicPaletteVariables(variant: ClassicVariant): Record<string, string> {
  const t = classicTokens(variant);
  const pinned: Record<string, string> = {
    'bg-primary': t.canvas,
    'bg-secondary': t.panel,
    surface: t.panel,
    'card-active': t.sectionBody,
    'button-text': t.selectionText,
    'text-primary': t.textLabel,
    'text-secondary': t.textSubhead,
    accent: t.textLabel,
    'border-color': t.controlBorder,
    'hover-color': t.textLabel,
    'menu-hover': t.canvas,
  };
  return Object.fromEntries(
    Object.entries(pinned).flatMap(([name, value]) => [
      [`--app-${name}`, value],
      [`--color-${name}`, value],
    ]),
  );
}

/**
 * Classic shows signed values with a spaced sign: `+ 0.35` and `− 40`. A positive value
 * gets its plus sign only on a slider that also goes below zero.
 */
export function classicSpacedSign(text: string, signed = false): string {
  if (/^[+\-−]\d/.test(text)) return text.replace(/^[+\-−]/, (sign) => `${sign === '+' ? '+' : '−'} `);
  return signed && /^\d/.test(text) && Number.parseFloat(text) > 0 ? `+ ${text}` : text;
}
