import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../store/useEditorStore';
import { DenoiseMethod, DetailsAdjustment, isToolActive } from '../../utils/adjustments';
import Slider from '../ui/Slider';

interface MaskDenoiseMixProps {
  value?: number;
  onChange(value: string | number): void;
  onDragStateChange?(isDragging: boolean): void;
}

/** A mask's share of the photo's AI Denoise (#314): added to its Amount, without running the model again. */
export default function MaskDenoiseMix({ value = 0, onChange, onDragStateChange }: MaskDenoiseMixProps) {
  const { t } = useTranslation();
  const isEnabled = useEditorStore(
    (state) => !!state.adjustments.aiDenoiseEnabled && isToolActive(state.adjustments.activeTools, 'noiseReduction'),
  );
  const isClassic = useEditorStore((state) => state.adjustments.aiDenoiseMethod === DenoiseMethod.Bm3d);

  if (!isEnabled) {
    return <p className="text-xs text-text-secondary px-1 py-2">{t('adjustments.details.aiDenoiseMaskHint')}</p>;
  }
  return (
    <Slider
      resetKey={DetailsAdjustment.AiDenoiseMix}
      label={isClassic ? t('adjustments.details.classicDenoise') : t('adjustments.details.aiDenoise')}
      max={100}
      min={-100}
      onChange={(e) => onChange(e.target.value)}
      step={1}
      value={value}
      onDragStateChange={onDragStateChange}
    />
  );
}
