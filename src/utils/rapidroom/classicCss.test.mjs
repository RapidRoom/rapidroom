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
      for (const selector of selectors) expect(selector).toMatch(/^html\[data-classic\](?: |$)/);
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

  it('restores the theme over the body palette only inside the opted-out scope', () => {
    const root = rules.find(({ selectors }) => selectors.includes('html[data-classic]'));
    const scope = rules.find(({ selectors }) => selectors.includes('html[data-classic] [data-theme-scope]'));
    const masksPanel = rules.find(({ selectors }) =>
      selectors.includes("html[data-classic] [data-theme-scope='panel']"),
    );
    const names = [...root.body.matchAll(/--classic-theme-([\w-]+): var\(--app-\1\)/g)].map((match) => match[1]);
    expect(names).toContain('surface');
    expect(names).toContain('bg-secondary');
    for (const name of names) {
      expect(scope.body).toContain(`--app-${name}: var(--classic-theme-${name});`);
      expect(scope.body).toContain(`--color-${name}: var(--app-${name});`);
    }
    expect(masksPanel.body).toContain('background-color: var(--color-bg-secondary)');
  });

  it('keeps menu shortcut badges on the same contrast pair as the hovered item', () => {
    const shortcut = rules.find(({ selectors }) =>
      selectors.includes('html[data-classic] .classic-menu-item:not(:disabled):hover kbd'),
    );
    expect(shortcut?.body).toContain('color: inherit');
    expect(shortcut?.body).toContain('background-color: inherit');
  });

  it('clears the photo well and the section body, so the file-info plate stays opaque', () => {
    const transparent = rules.filter(({ body }) => /background-color:\s*transparent/.test(body));
    const allowed = ['.classic-cell-photo', '.classic-section-body'];
    expect(transparent.length).toBeGreaterThan(0);
    for (const { selectors } of transparent) {
      for (const selector of selectors) {
        expect(
          allowed.some((part) => selector.includes(part)),
          selector,
        ).toBe(true);
      }
    }
  });

  it('draws one card per section and a shadow on the shells', () => {
    const section = rules.find(({ selectors }) => selectors.includes('html[data-classic] .classic-section'));
    const body = rules.find(({ selectors }) => selectors.includes('html[data-classic] .classic-section-body'));
    const shell = rules.find(({ selectors }) =>
      selectors.includes('html[data-classic] .bg-bg-secondary.rounded-lg:not(.shadow-2xl):not(.shadow-lg)'),
    );
    expect(section.body).toContain('box-shadow: var(--classic-shadow)');
    expect(section.body).toContain('background-color: var(--classic-section-body)');
    expect(body.body).toContain('background-color: transparent');
    expect(body.body).toContain('border-radius: var(--classic-radius-well)');
    expect(shell.body).toContain('border: 1px solid var(--classic-shell-border, var(--classic-section-edge))');
  });
});
