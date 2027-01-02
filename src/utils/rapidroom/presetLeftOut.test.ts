import i18n from 'i18next';
import { beforeAll, describe, expect, it } from 'vitest';
import type { Preset } from '../../types/editor';
import { englishWords, presetImportMessage, presetLeftOutText, presetUnavailableReason } from './presetLeftOut';
import de from '../../i18n/locales/rapidroom/de.json';
import en from '../../i18n/locales/rapidroom/en.json';

const preset = (extra: Partial<Preset>): Preset => ({ id: 'p', name: 'P', adjustments: { contrast: 12 }, ...extra });

beforeAll(() =>
  i18n.init({
    lng: 'de',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
    resources: { en: { translation: en }, de: { translation: de } },
  }),
);

describe('a preset from Lightroom that is not complete', () => {
  it('can be applied and says what is missing, in the language of the app and in English for the assistant', () => {
    const partly = preset({
      leftOut: [
        { key: 'cameraProfile', name: 'Camera Vivid' },
        { key: 'sharpening' },
        ...['A', 'B', 'C', 'D'].map((name) => ({ key: 'other', name })),
      ],
    });
    expect(presetUnavailableReason(partly)).toBeNull();
    expect(presetLeftOutText(partly)).toBe(
      'Nicht aus Lightroom übernommen: Kameraprofil (Camera Vivid), Radius und Details der Schärfung, andere Einstellungen (A, B, C …).',
    );
    expect(presetLeftOutText(partly, englishWords)).toContain('camera profile (Camera Vivid)');
    expect(presetLeftOutText(preset({}))).toBeNull();
  });

  it('asks for a new import when an older version noted only a part, and knows no internal name', () => {
    const older = presetLeftOutText(preset({ leftOut: [{ key: 'olderImport' }] }), englishWords);
    expect(older).toMatch(/^This preset was imported with an older version\. Import it again/);
    expect(presetLeftOutText(preset({ leftOut: [{ key: 'fromTheFuture' }] }), englishWords)).toBe(
      'Not taken over from Lightroom: other settings.',
    );
  });

  it('stays blocked only when nothing in it is of use', () => {
    const empty = preset({
      adjustments: {},
      unavailableReason: 'nothingUsable',
      leftOut: [{ key: 'masks' }],
    });
    expect(presetUnavailableReason(empty, null, englishWords)).toBe(
      'Nothing in this preset can be used in RapidRoom. Not taken over from Lightroom: masks.',
    );
    expect(presetUnavailableReason(preset({ unavailableReason: 'importAgain' }), null, englishWords)).toMatch(
      /Import it again\.$/,
    );
  });

  it('knows the camera by the name that Lightroom gives it, and names both when they differ', () => {
    const sony = preset({ cameraModelRestriction: 'Sony ILCE-7CM2' });
    expect(presetUnavailableReason(sony, { Make: 'SONY', Model: 'ILCE-7CM2' })).toBeNull();
    const nikon = preset({ cameraModelRestriction: 'Nikon Z 8' });
    expect(presetUnavailableReason(nikon, { Make: 'NIKON CORPORATION', Model: 'NIKON Z 8' })).toBeNull();
    for (const [wanted, Make, Model] of [
      ['Olympus E-M5 Mark II', 'OLYMPUS IMAGING CORP.', 'E-M5MarkII'],
      ['OM Digital Solutions OM-1', 'OM Digital Solutions', 'OM-1'],
      ['Leica SL2', 'Leica Camera AG', 'SL2'],
      ['Canon EOS R5', 'Canon', 'Canon EOS R5'],
    ])
      expect(presetUnavailableReason(preset({ cameraModelRestriction: wanted }), { Make, Model })).toBeNull();
    const r5 = preset({ cameraModelRestriction: 'Canon EOS R5' });
    expect(presetUnavailableReason(r5, { Make: 'Canon', Model: 'Canon EOS R5m2' })).not.toBeNull();
    expect(presetUnavailableReason(sony, { Make: 'SONY', Model: 'ILCE-7C' }, englishWords)).toBe(
      'Made for Sony ILCE-7CM2. This photo is from SONY ILCE-7C.',
    );
    expect(presetUnavailableReason(sony, {}, englishWords)).toBe('Made only for Sony ILCE-7CM2.');
  });

  it('is counted once in the message after the import', () => {
    const summary = { imported: 24, partly: 9, blocked: 1, leftOut: [['cameraProfile', 7] as [string, number]] };
    expect(presetImportMessage(summary)).toBe(
      'Importierte Vorgaben: 24. Ohne einige Einstellungen: 9 (Kameraprofil: 7). Nicht verwendbar: 1.',
    );
    expect(presetImportMessage({ imported: 0, partly: 0, blocked: 0, leftOut: [] })).toBeNull();
  });
});
