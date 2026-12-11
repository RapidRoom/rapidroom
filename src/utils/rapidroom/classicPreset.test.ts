import { describe, expect, it } from 'vitest';
import { classicVariantOf, isClassicPreset, normalizeWorkspacePreset } from './classicPreset';
import { usesClassicButtonLook } from './classicButton';

describe('workspace preset ids', () => {
  it('maps the ids saved before the single Classic preset to Classic', () => {
    for (const saved of ['lightroom', 'classic-dark', 'classic']) {
      expect(normalizeWorkspacePreset(saved)).toBe('classic');
      expect(classicVariantOf(saved)).toBe('classic');
      expect(isClassicPreset(saved)).toBe(true);
    }
  });

  it('keeps the current ids', () => {
    expect(normalizeWorkspacePreset('classic')).toBe('classic');
    expect(normalizeWorkspacePreset('rapidroom')).toBe('rapidroom');
    expect(classicVariantOf('rapidroom')).toBeNull();
  });

  it('treats a missing or unknown value as the default RapidRoom preset', () => {
    for (const value of [undefined, null, '', 'unknown', 3]) {
      expect(normalizeWorkspacePreset(value)).toBe('rapidroom');
      expect(isClassicPreset(value)).toBe(false);
      expect(classicVariantOf(value)).toBeNull();
    }
  });
});

describe('which buttons take the Classic look', () => {
  it('restyles plain accent and surface buttons', () => {
    expect(usesClassicButtonLook('')).toBe(true);
    expect(usesClassicButtonLook('w-full h-11')).toBe(true);
    expect(usesClassicButtonLook('bg-surface text-text-primary')).toBe(true);
  });

  it('keeps buttons that choose their own background or shape', () => {
    expect(usesClassicButtonLook('bg-red-500/15 text-red-400')).toBe(false);
    expect(usesClassicButtonLook('h-12 bg-transparent')).toBe(false);
    expect(usesClassicButtonLook('hover:bg-surface rounded-full')).toBe(false);
    expect(usesClassicButtonLook('px-3 rounded-md')).toBe(false);
  });
});
