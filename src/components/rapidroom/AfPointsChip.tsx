import { useTranslation } from 'react-i18next';

interface AfPointsChipProps {
  /** The overlay is on. */
  active: boolean;
  /** The photo's AF areas have been read and none are drawable. */
  empty: boolean;
}

export default function AfPointsChip({ active, empty }: AfPointsChipProps) {
  const { t } = useTranslation();
  if (!active) return null;
  return (
    <div className="pointer-events-none absolute top-12 right-3 z-50 rounded-full bg-black/75 px-3 py-1 text-xs text-white shadow-lg whitespace-nowrap">
      <span className="font-medium">{empty ? t('editor.afPointsNone') : t('editor.afPoints')}</span>
    </div>
  );
}
