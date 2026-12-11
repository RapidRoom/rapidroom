import { describe, expect, it } from 'vitest';
import {
  CLASSIC_METRICS,
  CLASSIC_TOKENS,
  classicCssVariables,
  classicPaletteVariables,
  classicSpacedSign,
  classicTokens,
} from './classicTokens';

const channel = (hex: string, offset: number) => {
  const c = parseInt(hex.slice(offset, offset + 2), 16) / 255;
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};
const luminance = (hex: string) => 0.2126 * channel(hex, 1) + 0.7152 * channel(hex, 3) + 0.0722 * channel(hex, 5);
const contrast = (a: string, b: string) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};

describe('contrast', () => {
  const t = classicTokens();

  it.each([
    ['label', t.textLabel, t.sectionBody],
    ['value', t.textValue, t.sectionBody],
    ['subhead', t.textSubhead, t.sectionBody],
    ['section title', t.textTitle, t.sectionBody],
    ['section title, pointed at', t.textTitle, t.control],
    ['button text', t.controlText, t.control],
    ['hovered button text', t.controlHoverText, t.controlHover],
    ['selected row text', t.selectionText, t.selection],
    ['module tab', t.textLabel, t.chrome],
    ['active module tab', t.textActive, t.chrome],
    ['filmstrip info bar', t.textLabel, t.panel],
    ['histogram EXIF row', t.textSubhead, t.sectionBody],
    ['cell index number', t.cellText, t.cell],
    ['selected cell index number', t.selectionText, t.selection],
  ])('keeps %s text at AA (4.5:1 or more)', (_name, foreground, background) => {
    expect(contrast(foreground, background)).toBeGreaterThanOrEqual(4.5);
  });

  it.each([
    ['menu item', t.textLabel, t.panel],
    ['disabled menu item', t.textSubhead, t.panel],
    ['menu item and shortcut, pointed at', t.selectionText, t.selection],
    // Tailwind red-400, the colour of a destructive menu item (not a Classic token).
    ['destructive menu item', '#ff6467', t.panel],
    ['destructive menu item, pointed at', '#ff6467', t.canvas],
    ['switch label on panel', t.textSubhead, t.panel],
    ['switch label on section', t.textSubhead, t.sectionBody],
    ['switch label on canvas', t.textSubhead, t.canvas],
  ])('keeps %s text at AA (4.5:1 or more)', (_name, foreground, background) => {
    expect(contrast(foreground, background)).toBeGreaterThanOrEqual(4.5);
  });

  it.each([
    ['switch knob, off, on its track', t.textSubhead, t.control],
    ['switch knob, on, on its track', t.selectionText, t.selection],
  ])('keeps the %s visible (3:1 or more)', (_name, foreground, background) => {
    expect(contrast(foreground, background)).toBeGreaterThanOrEqual(3);
  });

  it.each([
    ['clipping triangle', t.textTitle, t.scope],
    ['clipping triangle switched on', t.textActive, t.scope],
    ['selected cell outline', t.selectionText, t.selection],
  ])('keeps the %s visible (3:1 or more)', (_name, foreground, background) => {
    expect(contrast(foreground, background)).toBeGreaterThanOrEqual(3);
  });

  describe('palette pinned over the colour theme', () => {
    const pinned = classicPaletteVariables();
    const colours = (names: string[]) => names.map((name) => [name, pinned[`--color-${name}`]] as const);
    const surfaces = colours(['bg-primary', 'bg-secondary', 'surface', 'card-active', 'menu-hover']);

    it('mirrors every --app-* variable as --color-*, which Tailwind reads', () => {
      for (const [key, value] of Object.entries(pinned)) {
        if (key.startsWith('--app-')) expect(pinned[key.replace('--app-', '--color-')]).toBe(value);
      }
      expect(Object.keys(pinned).length).toBeGreaterThan(0);
    });

    it.each(surfaces)('keeps text, accent text and hover text at AA on %s', (_name, background) => {
      for (const text of ['text-primary', 'text-secondary', 'accent', 'hover-color']) {
        expect(contrast(pinned[`--color-${text}`], background), text).toBeGreaterThanOrEqual(4.5);
      }
    });

    it('keeps button text at AA on the accent fill', () => {
      expect(contrast(pinned['--color-button-text'], pinned['--color-accent'])).toBeGreaterThanOrEqual(4.5);
    });

    it('pins Dark colours, and the only non-grey is Dark text', () => {
      for (const value of Object.values(pinned)) {
        expect(value === '#e8eaed' || /^#([0-9a-f]{2})\1\1$/.test(value), value).toBe(true);
      }
      expect(Object.values(pinned)).toContain('#e8eaed');
    });
  });

  it('keeps the slider handle visible against the card and its rim', () => {
    expect(contrast(t.sliderHandle, t.sectionBody)).toBeGreaterThanOrEqual(3);
    expect(contrast(t.sliderHandle, t.sliderHandleRim)).toBeGreaterThanOrEqual(3);
  });
});

describe('Classic design values', () => {
  it('matches the Dark surfaces for option A', () => {
    const t = CLASSIC_TOKENS;
    expect(t).toEqual({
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
    });
    expect(CLASSIC_METRICS.radiusSection).toBe('15px');
    expect(CLASSIC_METRICS.radiusControl).toBe('8px');
    expect(CLASSIC_METRICS.radiusWell).toBe('8px');
    expect(CLASSIC_METRICS.shadow).toBe('0 1px 2px 0 rgb(0 0 0 / 0.05)');
    expect(CLASSIC_METRICS.shellBorder).toBe('#1c1c1c');
    expect(contrast(t.textSubhead, t.panel)).toBeCloseTo(5.87, 2);
    expect(contrast(t.textValue, t.sectionBody)).toBeCloseTo(6.36, 2);
    expect(contrast(t.textLabel, t.sectionBody)).toBeCloseTo(14.14, 2);
    expect(contrast(t.sliderHandle, t.sectionBody)).toBeCloseTo(6.06, 2);
    expect(contrast(t.sliderHandle, t.sliderHandleRim)).toBeCloseTo(6.19, 2);
  });

  it('publishes the shadow, radii and shell border as CSS variables', () => {
    const css = classicCssVariables();
    expect(css['--classic-radius-section']).toBe('15px');
    expect(css['--classic-radius-control']).toBe('8px');
    expect(css['--classic-radius-well']).toBe('8px');
    expect(css['--classic-shadow']).toBe(CLASSIC_METRICS.shadow);
    expect(css['--classic-shell-border']).toBe('#1c1c1c');
    expect(css['--classic-section-body']).toBe('#1c1c1c');
  });

  it('pins the Dark theme palette', () => {
    const pinned = classicPaletteVariables();
    expect(pinned['--color-bg-primary']).toBe('#181818');
    expect(pinned['--color-bg-secondary']).toBe('#232323');
    expect(pinned['--color-surface']).toBe('#1c1c1c');
    expect(pinned['--color-card-active']).toBe('#2b2b2b');
    expect(pinned['--color-button-text']).toBe('#000000');
    expect(pinned['--color-text-primary']).toBe('#e8eaed');
    expect(pinned['--color-text-secondary']).toBe('#9e9e9e');
    expect(pinned['--color-accent']).toBe('#ffffff');
    expect(pinned['--color-border-color']).toBe('#2d2d2d');
    expect(pinned['--color-hover-color']).toBe('#ffffff');
    expect(pinned['--color-menu-hover']).toBe('#181818');
  });
});

describe('classicSpacedSign', () => {
  it('spaces the sign of a value', () => {
    expect(classicSpacedSign('+0.35')).toBe('+ 0.35');
    expect(classicSpacedSign('0.35', true)).toBe('+ 0.35');
    expect(classicSpacedSign('0.35')).toBe('0.35');
    expect(classicSpacedSign('0', true)).toBe('0');
    expect(classicSpacedSign('-40')).toBe('− 40');
    expect(classicSpacedSign('0')).toBe('0');
    expect(classicSpacedSign('Auto')).toBe('Auto');
  });
});
