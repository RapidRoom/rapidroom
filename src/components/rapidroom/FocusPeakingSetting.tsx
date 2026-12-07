import { useTranslation } from 'react-i18next';
import SettingItem from '../panel/settings/SettingItem';
import Slider, { type SliderChangeEvent } from '../ui/Slider';
import type { AppSettings } from '../../types/settings';
import { DEFAULT_FOCUS_PEAKING_SENSITIVITY } from '../../hooks/useRapidRoomFocusPeaking';

interface FocusPeakingSettingProps {
  appSettings: AppSettings;
  onSettingsChange: (settings: AppSettings) => void;
}

export default function FocusPeakingSetting({ appSettings, onSettingsChange }: FocusPeakingSettingProps) {
  const { t } = useTranslation();

  return (
    <SettingItem
      label={t('settings.general.focusPeakingSensitivity')}
      description={t('settings.general.focusPeakingSensitivityDesc')}
    >
      <Slider
        label={t('settings.general.focusPeakingAmount')}
        min={0}
        max={100}
        step={1}
        value={Math.round((appSettings?.focusPeakingSensitivity ?? DEFAULT_FOCUS_PEAKING_SENSITIVITY) * 100)}
        defaultValue={50}
        onChange={(e: SliderChangeEvent) =>
          onSettingsChange({
            ...appSettings,
            focusPeakingSensitivity: Number(e.target.value) / 100,
          })
        }
        fillOrigin="min"
      />
    </SettingItem>
  );
}
