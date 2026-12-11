/**
 * Design tokens for the Classic look. Colour, type colour and the section shape
 * come from the Dark theme: one rounded card per section, no separate well.
 * Every text colour has to stay at or above 4.5:1 against the surface it sits on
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
  chrome: '#181818',
  canvas: '#181818',
  panel: '#232323',
  sectionBody: '#1c1c1c',
  sectionEdge: '#141414',
  scope: '#141414',
  control: '#2b2b2b',
  controlBorder: '#3a3a3a',
  controlText: '#e8eaed',
  controlHover: '#363636',
  controlHoverText: '#ffffff',
  selection: '#3a3a3a',
  selectionText: '#e8eaed',
  grid: '#141414',
  cell: '#232323',
  cellText: '#e8eaed',
  textActive: '#ffffff',
  textLabel: '#e8eaed',
  textValue: '#9e9e9e',
  textSubhead: '#9e9e9e',
  textTitle: '#e8eaed',
  sliderTrack: '#3a3a3a',
  sliderTrackEdge: '#101010',
  sliderHandle: '#9a9a9a',
  sliderHandleRim: '#1a1a1a',
};

export const CLASSIC_METRICS = {
  radiusSection: '15px',
  radiusControl: '8px',
  radiusWell: '8px',
  shadow: '0 1px 2px 0 rgb(0 0 0 / 0.05)',
  shellBorder: '#1c1c1c',
  sliderRow: '21px',
  sectionHeader: '26px',
  fontLabel: '11px',
  fontTitle: '14px',
} as const;

export function classicTokens(): ClassicTokens {
  return CLASSIC_TOKENS;
}

/** The pointed slider handle, tip up, drawn with its rim so one image carries both colours. */
export function classicHandleImage(tokens: Pick<ClassicTokens, 'sliderHandle' | 'sliderHandleRim'>): string {
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 11 15">` +
    `<polygon points="5.5,0.7 10.3,5.6 10.3,14.3 0.7,14.3 0.7,5.6" fill="${tokens.sliderHandle}" ` +
    `stroke="${tokens.sliderHandleRim}" stroke-width="1.2" stroke-linejoin="miter"/></svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
}

/** CSS custom properties applied to the document root while Classic is on. */
export function classicCssVariables(): Record<string, string> {
  const t = classicTokens();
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
    '--classic-radius-well': m.radiusWell,
    '--classic-shadow': m.shadow,
    '--classic-shell-border': m.shellBorder,
    '--classic-slider-row': m.sliderRow,
    '--classic-section-header': m.sectionHeader,
    '--classic-font-label': m.fontLabel,
    '--classic-font-title': m.fontTitle,
  };
}

/**
 * The colour theme's variables, pinned to Dark's colours on <body> while Classic is on,
 * so the panels, canvas surround and every nested panel look the same under any colour theme.
 * `--color-*` mirrors `--app-*` because Tailwind resolves it once at the root, so a body-level
 * `--app-*` alone would not reach the utilities. classicTokens.test.ts checks the text colours
 * against every pinned surface. `#e8eaed` is Dark's text colour; it is not a pure grey.
 */
export function classicPaletteVariables(): Record<string, string> {
  const t = classicTokens();
  const pinned: Record<string, string> = {
    'bg-primary': t.canvas,
    'bg-secondary': t.panel,
    surface: t.sectionBody,
    'card-active': t.control,
    'button-text': '#000000',
    'text-primary': t.textLabel,
    'text-secondary': t.textSubhead,
    accent: '#ffffff',
    'border-color': '#2d2d2d',
    'hover-color': '#ffffff',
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
