import { useLayoutEffect, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { DEFAULT_CROP_MASK, setCropMask, useCropMask } from '../../utils/rapidroom/cropMask';
import Slider from '../ui/Slider';
import './cropMask.css';

/** Gives the crop frame beside it the chosen cover, without drawing the canvas again at every step. */
export function CropMaskCover() {
  const ref = useRef<HTMLSpanElement>(null);
  const opacity = useCropMask() / 100;
  useLayoutEffect(() => {
    ref.current?.parentElement?.style.setProperty('--crop-mask-opacity', String(opacity));
  }, [opacity]);
  return <span ref={ref} hidden />;
}

export function CropMaskSlider() {
  const { t } = useTranslation();
  const value = useCropMask();
  return (
    <Slider
      label={t('editor.crop.mask')}
      min={0}
      max={100}
      step={1}
      value={value}
      defaultValue={DEFAULT_CROP_MASK}
      minLabel={t('settings.view.off')}
      fillOrigin="min"
      onChange={(e) => setCropMask(Number(e.target.value))}
    />
  );
}
