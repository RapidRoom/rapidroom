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
    const coloured = rules.filter(({ body }) => /\bcolor:\s*var\(--classic-text-(label|value)\)/.test(body));
    expect(coloured.length).toBe(2);
    for (const { selectors } of coloured) {
      for (const selector of selectors) expect(selector).toMatch(/\.classic-section /);
    }
  });
});
