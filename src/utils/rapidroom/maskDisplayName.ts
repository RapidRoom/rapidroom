import i18n from 'i18next';
import { Mask, type SubMask } from '../../types/masks';
import { formatMaskTypeName, getSubMaskName } from '../maskNames';

const withoutSoftHyphens = (name: string) => name.replace(/\u00ad/g, '');

const englishTypeName = (type: string) => {
  const key = type.replace(/^ai-/, '').replace(/-(\w)/g, (_, letter: string) => letter.toUpperCase());
  return i18n.getFixedT('en')(`masks.types.${key}` as 'masks.types.radial');
};

export const storedMaskTypeName = (type: string) => withoutSoftHyphens(formatMaskTypeName(type));

export const storedBackgroundName = () => withoutSoftHyphens(i18n.t('masks.types.background'));

export function displayMaskName(name: string) {
  const number = /^Mask (\d+)$/.exec(name)?.[1];
  return number && i18n.isInitialized ? i18n.t('editor.masks.patches.maskName', { count: Number(number) }) : name;
}

export function displaySubMaskName(subMask: Pick<SubMask, 'name' | 'type' | 'parameters'>) {
  const name = getSubMaskName(subMask);
  if (subMask.type === Mask.AiForeground && name === i18n.getFixedT('en')('masks.types.background'))
    return storedBackgroundName();
  return name === englishTypeName(subMask.type) ? storedMaskTypeName(subMask.type) : withoutSoftHyphens(name);
}
