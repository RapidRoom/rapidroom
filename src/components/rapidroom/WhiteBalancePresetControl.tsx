import { useTranslation } from 'react-i18next';
import { useEditorStore } from '../../store/useEditorStore';
import type { Adjustments } from '../../utils/adjustments';
import {
  activeWhiteBalancePreset,
  applyWhiteBalancePreset,
  whiteBalancePresetOptions,
  type WhiteBalancePresetId,
} from '../../utils/rapidroom/whiteBalancePresets';
import Dropdown from '../ui/Dropdown';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';

interface WhiteBalancePresetControlProps {
  adjustments: Adjustments;
  setAdjustments(updater: (prev: Adjustments) => Adjustments, label?: string): void;
}

export default function WhiteBalancePresetControl({ adjustments, setAdjustments }: WhiteBalancePresetControlProps) {
  const { t } = useTranslation();
  const isRaw = useEditorStore((state) => state.selectedImage?.isRaw ?? false);
  const isReady = useEditorStore((state) => state.selectedImage?.isReady ?? false);
  const activePreset = activeWhiteBalancePreset(adjustments);
  const availablePresets = whiteBalancePresetOptions(isRaw);
  const options = availablePresets.map((id) => ({
    disabled: id === 'custom',
    label: t(`adjustments.color.whiteBalancePreset.${id}`),
    value: id,
  }));

  const selectPreset = (preset: WhiteBalancePresetId) => {
    if (preset === 'custom' || preset === activePreset) return;
    const label = t(`adjustments.color.whiteBalancePreset.${preset}`);
    setAdjustments(
      (previous) => applyWhiteBalancePreset(previous, preset),
      t('adjustments.color.whiteBalancePreset.history', { preset: label }),
    );
  };

  return (
    <div className="mb-2 flex items-center gap-2">
      <Text variant={TextVariants.label} className="shrink-0">
        {t('adjustments.color.whiteBalancePreset.label')}
      </Text>
      <Dropdown
        className="min-w-0 flex-1"
        disabled={!isReady}
        onChange={selectPreset}
        options={options}
        triggerClassName="bg-surface-secondary mr-0! px-2! py-1.5!"
        value={availablePresets.includes(activePreset) ? activePreset : 'custom'}
      />
    </div>
  );
}
