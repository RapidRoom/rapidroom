// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import { hasFineAdjustmentModifier } from '../fineAdjustment';
import { altShowsInfluence, influenceAttributes, influenceTargetOf, sameInfluence } from './influencePreview';

describe('affected-area preview', () => {
  it('reads a marked control and ignores everything else', () => {
    document.body.innerHTML =
      '<div data-influence="tone:2" data-influence-label="Whites"><span id="knob"></span></div>';
    const knob = document.getElementById('knob');
    expect(influenceTargetOf(knob)).toEqual({ kind: 'tone', index: 2, label: 'Whites' });
    expect(influenceTargetOf(document.body)).toBeNull();
    expect(influenceAttributes(null)).toEqual({});
  });

  it('rejects a broken marker', () => {
    document.body.innerHTML = '<div id="bad" data-influence="tone:nope"></div>';
    expect(influenceTargetOf(document.getElementById('bad'))).toBeNull();
  });

  it('keeps Alt as fine adjustment, and does not take Ctrl+Alt or Meta+Alt', () => {
    expect(hasFineAdjustmentModifier({ shiftKey: false, altKey: true } as MouseEvent)).toBe(true);
    expect(hasFineAdjustmentModifier({ shiftKey: true, altKey: false } as MouseEvent)).toBe(true);
    expect(altShowsInfluence({ altKey: true, ctrlKey: false, metaKey: false })).toBe(true);
    expect(altShowsInfluence({ altKey: true, ctrlKey: true, metaKey: false })).toBe(false);
    expect(altShowsInfluence({ altKey: true, ctrlKey: false, metaKey: true })).toBe(false);
    expect(altShowsInfluence({ altKey: false, ctrlKey: false, metaKey: false })).toBe(false);
  });

  it('treats the same control as one view', () => {
    const target = { kind: 'hsl' as const, index: 4, label: 'Yellow' };
    expect(sameInfluence(target, { ...target })).toBe(true);
    expect(sameInfluence(target, { ...target, index: 5 })).toBe(false);
    expect(sameInfluence(null, null)).toBe(true);
  });
});
