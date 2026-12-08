import { describe, expect, it } from 'vitest';
import { classicVariantOf, isClassicPreset, normalizeWorkspacePreset } from './classicPreset';
import { usesClassicButtonLook } from './classicButton';

describe('workspace preset ids', () => {
  it('maps the id saved before the rename to Classic', () => {
    expect(normalizeWorkspacePreset('lightroom')).toBe('classic');
    expect(classicVariantOf('lightroom')).toBe('classic');
    expect(isClassicPreset('lightroom')).toBe(true);
  });

  it('keeps the current ids', () => {
    expect(normalizeWorkspacePreset('classic')).toBe('classic');
    expect(normalizeWorkspacePreset('classic-dark')).toBe('classic-dark');
    expect(normalizeWorkspacePreset('rapidroom')).toBe('rapidroom');
    expect(classicVariantOf('classic-dark')).toBe('classic-dark');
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
