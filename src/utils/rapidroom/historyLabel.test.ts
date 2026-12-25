import i18n from 'i18next';
import { afterAll, beforeAll, expect, it } from 'vitest';
import '../../i18n';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { describeHistoryChange } from '../editHistory';
import { displayHistoryLabel } from './historyLabel';

beforeAll(() => i18n.changeLanguage('de'));
afterAll(() => i18n.changeLanguage('en'));

it.each([
  ['Initial state', 'Ausgangszustand'],
  ['Add mask: Mask 1', 'Maske hinzugefügt: Maske 1'],
  ['Delete mask: Exposure', 'Maske gelöscht: Exposure'],
  ['Mask 2: add ai-subject', 'Maske 2: Motiv hinzugefügt'],
  ['Mask 1: Exposure 0 → +0.5', 'Maske 1: Belichtung 0 → +0.5'],
  ['HSL: Red: Hue 0 → +12', 'Farbmischer: Rot: Farbton 0 → +12'],
  ['Exposure, Contrast (+3 more)', 'Belichtung, Kontrast (+3 weitere)'],
  ['Lens Maker, Lens Model, Lens Tca Enabled on', 'Objektivkorrektur, Objektivkorrektur ein'],
  ['Motion Blur Highlights +30 → +40', 'Bewegungsunschärfe: Lichter +30 → +40'],
  ['Crop 3:2', 'Zuschneiden 3:2'],
  ['Preset: Exposure', 'Vorgabe: Exposure'],
  ['AI: Exposure 0 → +1', 'AI: Belichtung 0 → +1'],
  ['Point Color', 'Punktfarbe'],
  ['My own words', 'My own words'],
  ['Vorgabe: Fog Morning', 'Vorgabe: Fog Morning'],
  ['Schnappschuss: Contrast', 'Schnappschuss: Contrast'],
  ['Snapshot: Contrast', 'Schnappschuss: Contrast'],
  ['Instantané : Exposure', 'Schnappschuss: Exposure'],
  ['AI: Preset: Fog Morning 50', 'AI: Vorgabe: Fog Morning 50'],
  ['Preset: Constructor', 'Vorgabe: Constructor'],
  ['Constructor', 'Constructor'],
  ['Turned the glow on', 'Turned the glow on'],
  ['AI: Relight Portrait', 'AI: Relight Portrait'],
  ['Mask 1: Name Lights on', 'Maske 1: Name Lights on'],
  ['Tone curve (Red)', 'Gradationskurve (Rot)'],
])('shows "%s" as "%s"', (stored, shown) => {
  expect(displayHistoryLabel(stored)).toBe(shown);
});

it('knows the sliders and switches of the panels', () => {
  const unknown = Object.entries(INITIAL_ADJUSTMENTS).flatMap(([key, value]) => {
    if (typeof value !== 'number' && typeof value !== 'boolean') return [];
    const changed = { ...INITIAL_ADJUSTMENTS, [key]: typeof value === 'number' ? value + 1 : !value } as Adjustments;
    const { label, display } = describeHistoryChange(INITIAL_ADJUSTMENTS, changed, 'user');
    const name = (display?.name ?? label).replace(/ (on|off)$/, '');
    const shown = displayHistoryLabel(name);
    expect(shown).not.toMatch(/\w\.\w/);
    return shown === name && !name.startsWith('Lut') ? [name] : [];
  });
  expect(unknown).toEqual(['Baseline Exposure', 'Camera Exposure Compensation', 'Show Clipping']);
});

it('leaves the stored text alone in English', async () => {
  await i18n.changeLanguage('en');
  expect(displayHistoryLabel('Mask 1: add ai-subject (+2 more)')).toBe('Mask 1: add ai-subject (+2 more)');
});
