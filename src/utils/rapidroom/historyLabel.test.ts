import i18n from 'i18next';
import { afterAll, beforeAll, expect, it } from 'vitest';
import '../../i18n';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { Mask, SubMaskMode } from '../../types/masks';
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
  ['Mask 1: Visible off', 'Maske 1: Sichtbar aus'],
  ['Paste / Sync (Library)', 'Einfügen / Synchronisieren (Bibliothek)'],
  ['Reset (Library)', 'Einstellungen zurücksetzen (Bibliothek)'],
  ['Undo (Library)', 'Rückgängig (Bibliothek)'],
  ['Redo (Library)', 'Wiederholen (Bibliothek)'],
  ['Auto lens correction (Library)', 'Automatische Objektivkorrektur (Bibliothek)'],
  ['Edited outside History', 'Außerhalb des Verlaufs bearbeitet'],
  ['Lightroom: Develop', 'Lightroom: Entwickeln'],
  ['AI: Reset adjustments', 'AI: Anpassungen zurücksetzen'],
  ['AI: Auto adjustments', 'AI: Automatische Anpassungen'],
  ['AI: Background completion', 'AI: Hintergrundbearbeitung abgeschlossen'],
  ['AI: Masks: Subject', 'AI: Masken: Subject'],
  ['AI: Generate Relight map', 'AI: Relight-Karte erzeugen'],
  ['AI: Generate Subject mask', 'AI: Subject-Maske erzeugen'],
  ['Tool Visibility', 'Werkzeugsichtbarkeit'],
  ['Rating', 'Bewertung'],
  ['Video', 'Video'],
  ['Snapshot: Reset (Library)', 'Schnappschuss: Reset (Library)'],
  ['A backend label added later', 'A backend label added later'],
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
  expect(unknown).toEqual(['Show Clipping']);
});

it('translates a radial mask move recorded in English', () => {
  const shape = {
    id: 'shape',
    type: Mask.Radial,
    visible: true,
    invert: false,
    opacity: 100,
    mode: SubMaskMode.Additive,
    parameters: { centerX: 1, centerY: 2, radiusX: 3, radiusY: 4, rotation: 0, feather: 0 },
  };
  const mask = {
    id: 'radial',
    name: 'Mask 1',
    visible: true,
    invert: false,
    opacity: 100,
    adjustments: { ...INITIAL_MASK_ADJUSTMENTS },
    subMasks: [shape],
  };
  const before = { ...INITIAL_ADJUSTMENTS, masks: [mask] };
  const after = {
    ...INITIAL_ADJUSTMENTS,
    masks: [
      {
        ...mask,
        subMasks: [{ ...shape, parameters: { ...shape.parameters, centerX: 2, centerY: 3, radiusX: 4, radiusY: 5 } }],
      },
    ],
  };
  const { label } = describeHistoryChange(before, after, 'user');
  expect(label).toBe('Mask 1: Center X +1 → +2, Center Y +2 → +3, Radius X +3 → +4, Radius Y +4 → +5');
  expect(displayHistoryLabel(label)).toBe(
    'Maske 1: Zentrum X +1 → +2, Zentrum Y +2 → +3, Radius X +3 → +4, Radius Y +4 → +5',
  );
});

it('uses the current language each time a database label is displayed', async () => {
  expect(displayHistoryLabel('Paste / Sync (Library)')).toBe('Einfügen / Synchronisieren (Bibliothek)');
  await i18n.changeLanguage('fr');
  expect(displayHistoryLabel('Paste / Sync (Library)')).toBe('Coller / Synchroniser (Bibliothèque)');
  await i18n.changeLanguage('de');
});

it('leaves the stored text alone in English', async () => {
  await i18n.changeLanguage('en');
  expect(displayHistoryLabel('Mask 1: add ai-subject (+2 more)')).toBe('Mask 1: add ai-subject (+2 more)');
});
