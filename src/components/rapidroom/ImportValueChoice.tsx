import { useTranslation } from 'react-i18next';
import Text from '../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';

interface ImportValueChoiceProps {
  appName: string;
  count: number;
  disabled: boolean;
  onChange(useAppValues: boolean): void;
  sendsToLightroom: boolean;
  useAppValues: boolean;
}

/** Asks which values win where a photo has different ones in RapidRoom and in the other app. */
export default function ImportValueChoice({
  appName,
  count,
  disabled,
  onChange,
  sendsToLightroom,
  useAppValues,
}: ImportValueChoiceProps) {
  const { t } = useTranslation();
  if (count === 0) return null;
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
      {sendsToLightroom && !useAppValues && (
        <Text variant={TextVariants.small}>{t('library.importCatalog.keptNotSent')}</Text>
      )}
    </div>
  );
}
