import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const css = readFileSync(new URL('../../rapidroom-classic.css', import.meta.url), 'utf8').replace(
  /\/\*[\s\S]*?\*\//g,
  '',
);
const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, selector, body]) => ({
  selectors: selector.split(',').map((part) => part.trim()),
  body,
}));

describe('rapidroom-classic.css', () => {
  it('scopes every rule to html[data-classic], so the default look is untouched', () => {
    expect(rules.length).toBeGreaterThan(0);
    for (const { selectors } of rules) {
      for (const selector of selectors) expect(selector).toMatch(/^html\[data-classic\] /);
    }
  });

  it('gives theme text inside a Classic section the Classic greys', () => {
    const section = rules.find(({ selectors }) => selectors.includes('html[data-classic] .classic-section'));
    expect(section.body).toContain('--color-text-primary: var(--classic-text-label)');
    expect(section.body).toContain('--color-text-secondary: var(--classic-text-subhead)');
  });

  it('sets slider text colours only inside a Classic section', () => {
    const coloured = rules.filter(
      ({ selectors, body }) =>
        selectors.some((selector) => selector.includes('classic-slider')) &&
        /\bcolor:\s*var\(--classic-text-(label|value)\)/.test(body),
    );
    expect(coloured.length).toBe(2);
    for (const { selectors } of coloured) {
      for (const selector of selectors) expect(selector).toMatch(/\.classic-section /);
    }
  });

  it('takes every colour from a --classic-* token, so the contrast tests cover it', () => {
    for (const { body } of rules) {
      expect(body).not.toMatch(/#[0-9a-f]{3,8}\b|\brgba?\(|\bhsla?\(/i);
    }
  });

  it('letterboxes cell thumbnails and keeps the index number out of the picture', () => {
    const image = rules.find(({ selectors }) => selectors.includes('html[data-classic] .classic-cell img'));
    expect(image.body).toContain('object-fit: contain');
    expect(image.body).toMatch(/padding:\s*\d+px/);
  });

  it('styles every class the Masks panel, tool tiles, switches and menus add under Classic', () => {
    const wanted = [
      'classic-mask-heading',
      'classic-mask-row',
      'classic-mask-name',
      'classic-mask-add',
      'classic-mask-children',
      'classic-mask-thumb',
      'classic-mask-tool-tile',
      'classic-menu',
      'classic-menu-item',
      'classic-switch-track',
      'classic-switch-knob',
      'classic-switch-label',
    ];
    const selectors = rules.flatMap(({ selectors }) => selectors);
    for (const name of wanted) {
      expect(
        selectors.some((selector) => selector.includes(`.${name}`)),
        name,
      ).toBe(true);
    }
  });

  it('marks the selected mask row with the selection grey and its text colour', () => {
    const selected = rules.find(({ selectors }) =>
      selectors.includes("html[data-classic] .classic-mask-row[data-classic-state='selected']"),
    );
    expect(selected.body).toContain('background-color: var(--classic-selection)');
    expect(selected.body).toContain('color: var(--classic-selection-text)');
    expect(selected.body).toContain('--color-text-primary: var(--classic-selection-text)');
  });

  it('keeps menu shortcut badges on the same contrast pair as the hovered item', () => {
    const shortcut = rules.find(({ selectors }) =>
      selectors.includes('html[data-classic] .classic-menu-item:not(:disabled):hover kbd'),
    );
    expect(shortcut?.body).toContain('color: inherit');
    expect(shortcut?.body).toContain('background-color: inherit');
  });

  it('draws the add, subtract and intersect tiles in white, black and the selection grey', () => {
    const tile = (mode) =>
      rules.find(({ selectors }) =>
        selectors.includes(`html[data-classic] .classic-mask-thumb[data-classic-mode='${mode}']`),
      );
    expect(tile('subtractive').body).toContain('background-color: var(--classic-chrome)');
    expect(tile('intersect').body).toContain('background-color: var(--classic-selection)');
    const base = rules.find(({ selectors }) => selectors.includes('html[data-classic] .classic-mask-thumb'));
    expect(base.body).toContain('background-color: var(--classic-text-active)');
  });

  it('clears the photo-well background only, so the file-info plate stays opaque', () => {
    const transparent = rules.filter(({ body }) => /background-color:\s*transparent/.test(body));
    expect(transparent.length).toBeGreaterThan(0);
    for (const { selectors } of transparent) {
      for (const selector of selectors) expect(selector).toContain('.classic-cell-photo');
    }
  });
});
