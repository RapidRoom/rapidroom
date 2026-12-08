import { describe, expect, it } from 'vitest';
import {
  CLASSIC_DARK_GREYS,
  CLASSIC_TOKENS,
  CLASSIC_DARK_TEXT,
  classicCssVariables,
  classicPaletteVariables,
  classicSpacedSign,
  classicTokens,
  type ClassicTokens,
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

const VARIANTS = ['classic', 'classic-dark'] as const;

describe.each(VARIANTS)('%s contrast', (variant) => {
  const t = classicTokens(variant);

  it.each([
    ['label', t.textLabel, t.sectionBody],
    ['value', t.textValue, t.sectionBody],
    ['subhead', t.textSubhead, t.sectionBody],
    ['section title', t.textTitle, t.panel],
    ['button text', t.controlText, t.control],
    ['hovered button text', t.controlHoverText, t.controlHover],
    ['selected row text', t.selectionText, t.selection],
    ['module tab', t.textLabel, t.chrome],
    ['active module tab', t.textActive, t.chrome],
    ['filmstrip info bar', t.textLabel, t.chrome],
    ['histogram EXIF row', t.textSubhead, t.sectionBody],
    ['cell index number', t.cellText, t.cell],
    ['selected cell index number', t.selectionText, t.selection],
  ])('keeps %s text at AA (4.5:1 or more)', (_name, foreground, background) => {
    expect(contrast(foreground, background)).toBeGreaterThanOrEqual(4.5);
  });

  // Masks (part 3). Text pairs are AA; icons and the switch knob only need 3:1.
  it.each([
    ['mask list heading', t.textTitle, t.panel],
    ['mask row name', t.textLabel, t.sectionBody],
    ['mask row icon', t.textSubhead, t.sectionBody],
    ['hovered mask row name', t.controlText, t.control],
    ['hovered mask row button', t.textActive, t.control],
    ['selected mask row name and cutout icon', t.selectionText, t.selection],
    ['selected mask row button, pointed at', t.chrome, t.selection],
    ['rename field text', t.textLabel, t.canvas],
    ['add-subtract tile, add (icon on white)', t.chrome, t.textActive],
    ['add-subtract tile, subtract (icon on black)', t.textActive, t.chrome],
    ['add-subtract tile, intersect (icon on grey)', t.selectionText, t.selection],
    ['Add new mask button', t.controlText, t.control],
    ['Add new mask button, pointed at', t.controlHoverText, t.controlHover],
    ['mask tool tile label', t.controlText, t.control],
    ['mask tool tile label, pointed at', t.controlHoverText, t.controlHover],
    ['menu item', t.textLabel, t.panel],
    ['disabled menu item', t.textSubhead, t.panel],
    ['menu item, pointed at', t.selectionText, t.selection],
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
    const pinned = classicPaletteVariables(variant);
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

    it('does not depend on any colour theme: every value is a Classic grey', () => {
      for (const value of Object.values(pinned)) expect(value).toMatch(/^#([0-9a-f]{2})\1\1$/);
    });
  });

  it('keeps the slider handle visible against the body and its rim', () => {
    expect(contrast(t.sliderHandle, t.sectionBody)).toBeGreaterThanOrEqual(3);
    expect(contrast(t.sliderHandle, t.sliderHandleRim)).toBeGreaterThanOrEqual(3);
  });

  it('exposes the same set of CSS variables', () => {
    expect(Object.keys(classicCssVariables(variant)).sort()).toEqual(
      Object.keys(classicCssVariables('classic')).sort(),
    );
  });
});

describe('Classic design values', () => {
  it('matches the contrast figures the maintainer approved', () => {
    const t = CLASSIC_TOKENS;
    expect(t.textLabel).toBe('#c0c0c0');
    expect(t.textValue).toBe('#b8b8b8');
    expect(t.textSubhead).toBe('#b5b5b5');
    expect(contrast(t.textLabel, t.sectionBody)).toBeCloseTo(5.11, 2);
    expect(contrast(t.textValue, t.sectionBody)).toBeCloseTo(4.68, 2);
    expect(contrast(t.textSubhead, t.sectionBody)).toBeCloseTo(4.53, 2);
    expect(contrast(t.sliderHandle, t.sectionBody)).toBeCloseTo(3.3, 2);
    expect(contrast(t.sliderHandle, t.sliderHandleRim)).toBeCloseTo(6.19, 2);
  });
});

describe('Classic dark', () => {
  const entries = Object.entries(CLASSIC_DARK_GREYS) as Array<[keyof ClassicTokens, string]>;

  it('only overrides grey values, and only to darker greys', () => {
    expect(entries.length).toBeGreaterThan(0);
    for (const [key, value] of entries) {
      expect(value, key).toMatch(/^#([0-9a-f]{2})\1\1$/);
      expect(luminance(value), key).toBeLessThanOrEqual(luminance(CLASSIC_TOKENS[key]));
    }
  });

  it('changes one text colour, the cell index number, because dark cells need light text', () => {
    expect(Object.keys(CLASSIC_DARK_TEXT)).toEqual(['cellText']);
    expect(classicTokens('classic-dark').cellText).toBe(CLASSIC_TOKENS.textLabel);
  });

  it('leaves every other text colour as it is in Classic', () => {
    const dark = classicTokens('classic-dark');
    const shared = [
      'textLabel',
      'textValue',
      'textSubhead',
      'textTitle',
      'controlText',
      'controlHoverText',
      'selectionText',
      'sliderHandle',
      'textActive',
    ] as const;
    for (const key of shared) {
      expect(dark[key]).toBe(CLASSIC_TOKENS[key]);
    }
  });

  it('differs from Classic in the CSS variables it sets', () => {
    expect(classicCssVariables('classic-dark')['--classic-section-body']).not.toBe(
      classicCssVariables('classic')['--classic-section-body'],
    );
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
