import { SquareUser } from 'lucide-react';
import { Mask, type MaskType, type SubMask } from '../../types/masks';
import { storedBackgroundName } from './maskDisplayName';

/** Lightroom's Background: a Foreground mask that starts inverted. The file knows no other type. */
export const BACKGROUND_MASK_TYPE: MaskType = {
  disabled: false,
  icon: SquareUser,
  id: 'background',
  invert: true,
  name: 'Background',
  type: Mask.AiForeground,
};

export const asCreated = (subMask: SubMask, maskType: MaskType): SubMask =>
  maskType.invert ? { ...subMask, invert: true, name: storedBackgroundName() } : subMask;
