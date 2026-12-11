import { useTranslation } from 'react-i18next';
import Slider from '../ui/Slider';
import { useVideoKind } from '../../store/videoIntegration';

// Whole-mask Refine edge (0 = off). Stills only: video masks are made without the photo guide.
export default function MaskRefineEdgeSlider({
  value,
  onChange,
  onDragStateChange,
  resetKey,
}: {
  value: number | undefined;
  onChange(value: number): void;
  onDragStateChange?(state: boolean): void;
  resetKey: string;
}) {
  const { t } = useTranslation();
  const videoKind = useVideoKind();
  if (videoKind !== 'none') return null;
  return (
    <Slider
      defaultValue={0}
      label={
        <span data-tooltip={t('editor.masks.settings.refineEdgeTooltip')}>{t('editor.masks.settings.refineEdge')}</span>
      }
      resetKey={resetKey}
      max={100}
      min={0}
      value={value ?? 0}
      onChange={(e) => onChange(Number(e.target.value))}
      step={1}
      fillOrigin="min"
      onDragStateChange={onDragStateChange}
    />
  );
}
