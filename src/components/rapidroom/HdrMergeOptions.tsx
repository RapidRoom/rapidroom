import { useTranslation } from 'react-i18next';
import { HDR_DEGHOST_LEVELS, HdrSettings } from '../../types/library';
import { TextVariants } from '../../types/typography';
import SegmentedControl from '../ui/SegmentedControl';
import Switch from '../ui/Switch';
import Text from '../ui/Text';

const DEGHOST_LABELS = {
  off: 'modals.hdr.deghostOff',
  low: 'modals.hdr.deghostLow',
  medium: 'modals.hdr.deghostMedium',
  high: 'modals.hdr.deghostHigh',
} as const;

interface HdrDeghostLevelProps {
  onChange(level: HdrSettings['deghost']): void;
  value: HdrSettings['deghost'];
}

export function HdrDeghostLevel({ onChange, value }: HdrDeghostLevelProps) {
  const { t } = useTranslation();
  return (
    <div>
      <Text variant={TextVariants.heading} className="mb-2">
        {t('modals.hdr.deghost')}
      </Text>
      <div role="group" aria-label={t('modals.hdr.deghost')}>
        <SegmentedControl
          options={HDR_DEGHOST_LEVELS.map((id) => ({ id, label: t(DEGHOST_LABELS[id]) }))}
          value={value}
          onChange={onChange}
        />
      </div>
    </div>
  );
}

interface HdrDeghostOptionsProps {
  onChange(patch: Partial<HdrSettings>): void;
  onShowGhostsChange(show: boolean): void;
  settings: HdrSettings;
  showGhosts: boolean;
}

export default function HdrDeghostOptions({
  onChange,
  onShowGhostsChange,
  settings,
  showGhosts,
}: HdrDeghostOptionsProps) {
  const { t } = useTranslation();
  return (
    <>
      <HdrDeghostLevel value={settings.deghost} onChange={(deghost) => onChange({ deghost })} />
      <Switch
        className="mt-3"
        label={t('modals.hdr.showGhosts')}
        checked={showGhosts && settings.deghost !== 'off'}
        disabled={settings.deghost === 'off'}
        onChange={onShowGhostsChange}
        tooltip={t('modals.hdr.showGhostsHint')}
      />
    </>
  );
}
