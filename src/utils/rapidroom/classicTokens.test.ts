import { describe, expect, it } from 'vitest';
import {
  CLASSIC_DARK_GREYS,
  CLASSIC_TOKENS,
  classicCssVariables,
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
  ])('keeps %s text at AA (4.5:1 or more)', (_name, foreground, background) => {
    expect(contrast(foreground, background)).toBeGreaterThanOrEqual(4.5);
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

  it('leaves every text colour as it is in Classic', () => {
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
