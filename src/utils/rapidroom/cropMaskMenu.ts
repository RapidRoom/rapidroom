import type { TFunction } from 'i18next';
import { Check, Crop } from 'lucide-react';
import { OPTION_SEPARATOR } from '../../types/ui';
import { CROP_MASK_STEPS, getCropMask, setCropMask } from './cropMask';

/** "Crop Mask" on top of the photo's menu while cropping, as in Lightroom. */
export const cropMaskMenu = (t: TFunction) => {
  const current = getCropMask();
  return [
    {
      label: t('editor.crop.mask'),
      icon: Crop,
      submenu: CROP_MASK_STEPS.map((value) => ({
        label: value === 0 ? t('settings.view.off') : `${value}%`,
        icon: value === current ? Check : undefined,
        onClick: () => setCropMask(value),
      })),
    },
    { type: OPTION_SEPARATOR },
  ];
};
