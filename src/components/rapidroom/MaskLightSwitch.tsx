import { useTranslation } from 'react-i18next';
import type { MaskLightMode } from '../../utils/rapidroom/maskLight';
import SegmentedControl from '../ui/SegmentedControl';

interface MaskLightSwitchProps {
  mode: MaskLightMode;
  onChange(mode: MaskLightMode): void;
}

export default function MaskLightSwitch({ mode, onChange }: MaskLightSwitchProps) {
  const { t } = useTranslation();
  return (
    <SegmentedControl<MaskLightMode>
      className="mb-2"
      options={(['relative', 'absolute'] as const).map((id) => ({
        id,
        label: t(`adjustments.color.maskLight.${id}`),
        tooltip: t(`adjustments.color.maskLight.${id}Tooltip`),
      }))}
      value={mode}
      onChange={onChange}
    />
  );
}
