import i18n from 'i18next';
import { afterAll, expect, it } from 'vitest';
import '../../i18n';
import { Mask } from '../../types/masks';
import { asCreated, BACKGROUND_MASK_TYPE } from './backgroundMask';
import { displayMaskName, displaySubMaskName, storedMaskTypeName } from './maskDisplayName';
import { createSubMask } from '../maskUtils';

const radial = (name: string) => ({ type: Mask.Radial, name });

afterAll(() => i18n.changeLanguage('en'));

it('translates names the app gave in English and leaves typed ones alone', async () => {
  await i18n.changeLanguage('lt');

  expect(displaySubMaskName(radial('Radial'))).toBe(storedMaskTypeName(Mask.Radial));
  expect(displaySubMaskName(radial('Radial'))).not.toBe('Radial');
  expect(displaySubMaskName(radial('Sky'))).toBe('Sky');
  expect(displaySubMaskName(radial('Radial on the lamp'))).toBe('Radial on the lamp');
  expect(displayMaskName('Mask 2')).toBe(i18n.t('editor.masks.patches.maskName', { count: 2 }));
  expect(displayMaskName('Mask 2 (sky)')).toBe('Mask 2 (sky)');
});

it('never puts the soft hyphen of a tile label into a mask name', async () => {
  await i18n.changeLanguage('lt');

  expect(i18n.t('masks.types.rectangle')).toContain('\u00ad');
  expect(storedMaskTypeName(Mask.Rectangle)).not.toContain('\u00ad');
});

it('names a Background mask like the other masks', async () => {
  await i18n.changeLanguage('de');

  expect(i18n.t('masks.types.background')).toContain('\u00ad');
  const mask = asCreated(createSubMask(Mask.AiForeground, { width: 6000, height: 4000 }), BACKGROUND_MASK_TYPE);
  expect(mask.name).toBe('Hintergrund');
  expect(displaySubMaskName({ ...mask, name: 'Background' })).toBe('Hintergrund');
});
