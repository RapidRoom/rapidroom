import { useTranslation } from 'react-i18next';
import { HDR_DEGHOST_LEVELS, HdrBracketPhoto, HdrSettings } from '../../types/library';
import { TextVariants } from '../../types/typography';
import Dropdown from '../ui/Dropdown';
import SegmentedControl from '../ui/SegmentedControl';
import Switch from '../ui/Switch';
import Text from '../ui/Text';

const AUTOMATIC = '';

const DEGHOST_LABELS = {
  off: 'modals.hdr.deghostOff',
  low: 'modals.hdr.deghostLow',
  medium: 'modals.hdr.deghostMedium',
  high: 'modals.hdr.deghostHigh',
} as const;

const photoLabel = ({ path, ev }: HdrBracketPhoto) =>
  `${path.split(/[\\/]/).pop()} (${ev > 0 ? '+' : ev < 0 ? '−' : ''}${Math.abs(ev)} EV)`;

interface HdrOptionProps {
  onChange(patch: Partial<HdrSettings>): void;
  settings: HdrSettings;
}

export function HdrDeghostOptions({
  onChange,
  onShowGhostsChange,
  settings,
  showGhosts,
}: HdrOptionProps & { onShowGhostsChange(show: boolean): void; showGhosts: boolean }) {
  const { t } = useTranslation();
  return (
    <>
      <Text variant={TextVariants.heading} className="mb-2">
        {t('modals.hdr.deghost')}
      </Text>
      <SegmentedControl
        options={HDR_DEGHOST_LEVELS.map((id) => ({ id, label: t(DEGHOST_LABELS[id]) }))}
        value={settings.deghost}
        onChange={(deghost) => onChange({ deghost })}
      />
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

export function HdrReferenceOption({
  bracket,
  onChange,
  settings,
}: HdrOptionProps & { bracket: Array<HdrBracketPhoto> }) {
  const { t } = useTranslation();
  return (
    <>
      <Text variant={TextVariants.heading} className="mb-2">
        {t('modals.hdr.reference')}
      </Text>
      <Dropdown
        options={[
          { label: t('modals.hdr.referenceAuto'), value: AUTOMATIC },
          ...bracket.map((photo) => ({ label: photoLabel(photo), value: photo.path })),
        ]}
        value={settings.reference ?? AUTOMATIC}
        onChange={(path) => onChange({ reference: path || null })}
      />
      <Text variant={TextVariants.small} className="mt-2">
        {t('modals.hdr.referenceHint')}
      </Text>
    </>
  );
}
