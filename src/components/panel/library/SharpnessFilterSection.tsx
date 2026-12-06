import { useTranslation } from 'react-i18next';
import SegmentedControl from '../../ui/SegmentedControl';
import Text from '../../ui/Text';
import { TextColors, TextVariants } from '../../../types/typography';
import type { FilterCriteria } from '../../../types/library';
import type { SharpnessFilter, SharpnessLevel } from '../../../utils/focusScores';
import { ViewOptionSection } from './ViewOptionControls';

interface SharpnessFilterSectionProps {
  filterCriteria: FilterCriteria;
  setFilterCriteria(update: (prev: FilterCriteria) => FilterCriteria): void;
}

/** Blurry / sharp filter, on the culling modal's Low/Medium/High blur thresholds. */
export default function SharpnessFilterSection({ filterCriteria, setFilterCriteria }: SharpnessFilterSectionProps) {
  const { t } = useTranslation();
  const filter: SharpnessFilter = filterCriteria.sharpness ?? 'all';
  const level: SharpnessLevel = filterCriteria.sharpnessLevel ?? 'medium';

  return (
    <ViewOptionSection title={t('library.filters.sharpness.title')}>
      <div data-tooltip={t('library.filters.sharpness.hint')}>
        <SegmentedControl
          tone="subtle"
          options={[
            { id: 'all' as SharpnessFilter, label: t('library.filters.sharpness.all') },
            { id: 'blurry' as SharpnessFilter, label: t('library.filters.sharpness.blurry') },
            { id: 'sharp' as SharpnessFilter, label: t('library.filters.sharpness.sharp') },
          ]}
          value={filter}
          onChange={(val) => setFilterCriteria((prev) => ({ ...prev, sharpness: val }))}
        />
      </div>
      {filter !== 'all' && (
        <div className="pt-2 space-y-1">
          <SegmentedControl
            tone="subtle"
            options={[
              { id: 'low' as SharpnessLevel, label: t('modals.culling.sensitivity.low') },
              { id: 'medium' as SharpnessLevel, label: t('modals.culling.sensitivity.medium') },
              { id: 'high' as SharpnessLevel, label: t('modals.culling.sensitivity.high') },
            ]}
            value={level}
            onChange={(val) => setFilterCriteria((prev) => ({ ...prev, sharpnessLevel: val }))}
          />
          <Text variant={TextVariants.small} color={TextColors.secondary} className="px-1">
            {t(`modals.culling.blurLevels.${level}`)}
          </Text>
        </div>
      )}
    </ViewOptionSection>
  );
}
