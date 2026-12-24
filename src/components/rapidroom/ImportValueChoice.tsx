import { Loader2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import Text from '../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';

interface ImportValueChoiceProps {
  appName: string;
  /** `null` while the photos are being compared. */
  count: number | null;
  disabled: boolean;
  onChange(useAppValues: boolean): void;
  startsLink: boolean;
  useAppValues: boolean;
}

/** Asks which values win where a photo has different ones in RapidRoom and in the other app. */
export default function ImportValueChoice({
  appName,
  count,
  disabled,
  onChange,
  startsLink,
  useAppValues,
}: ImportValueChoiceProps) {
  const { t } = useTranslation();
  if (count === 0) return null;
  if (count === null) {
    return (
      <div className="flex items-center gap-2" role="status">
        <Loader2 size={14} className="animate-spin text-text-secondary" />
        <Text variant={TextVariants.small}>{t('library.importCatalog.comparingValues')}</Text>
      </div>
    );
  }
  const options = [
    { value: false, label: t('library.importCatalog.keepValues') },
    { value: true, label: t('library.importCatalog.useValues', { app: appName }) },
  ];
  return (
    <div className="space-y-2" data-testid="import-value-choice">
      <Text
        id="import-value-choice"
        variant={TextVariants.small}
        color={TextColors.primary}
        weight={TextWeights.semibold}
      >
        {t('library.importCatalog.valuesDiffer', { count, app: appName })}
      </Text>
      <div role="radiogroup" aria-labelledby="import-value-choice" className="flex flex-col gap-2">
        {options.map((option) => (
          <label key={String(option.value)} className="flex items-start gap-2 cursor-pointer">
            <input
              type="radio"
              name="import-value-choice"
              checked={useAppValues === option.value}
              disabled={disabled}
              onChange={() => onChange(option.value)}
              className="mt-1"
            />
            <Text as="span">{option.label}</Text>
          </label>
        ))}
      </div>
      {startsLink && !useAppValues && (
        <Text variant={TextVariants.small}>{t('library.importCatalog.keptNotSent')}</Text>
      )}
      {useAppValues && <Text variant={TextVariants.small}>{t('library.importCatalog.replacesValues')}</Text>}
    </div>
  );
}
