import { useTranslation } from 'react-i18next';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useFocusScore } from '../../../hooks/useFocusScores';

/** The photo's sharpness score (issue #744), styled like the focus distance row. */
export default function SharpnessRow({ path }: { path: string | null | undefined }) {
  const { t } = useTranslation();
  const score = useFocusScore(path);
  if (!path) return null;

  const value =
    score === undefined
      ? t('editor.metadata.sharpness.measuring')
      : score === null
        ? t('editor.metadata.sharpness.none')
        : Math.round(score.sharpness).toString();

  return (
    <div
      className="flex items-center justify-between gap-2 bg-surface border border-surface px-3 py-2 rounded-xl cursor-default"
      data-tooltip={t('library.filters.sharpness.hint')}
    >
      <Text
        as="span"
        variant={TextVariants.small}
        color={TextColors.secondary}
        weight={TextWeights.medium}
        className="shrink-0"
      >
        {t('editor.metadata.sharpness.label')}
      </Text>
      <Text as="span" variant={TextVariants.small} weight={TextWeights.medium} color={TextColors.primary}>
        {value}
      </Text>
    </div>
  );
}
